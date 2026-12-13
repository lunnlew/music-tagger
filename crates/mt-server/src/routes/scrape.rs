//! 刮削（scrape）域：HTTP handlers + 匹配/提议核心逻辑。
//!
//! 从 lib.rs 原样搬迁（T98）：函数体逐字未动。handlers 与被
//! scrape worker / 测试共用的 helper 设为 `pub(crate)`；
//! propose_one_core 等内部实现保持私有。

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use mt_core::{TrackMeta, Weights, recognize};
use rusqlite::params;
use serde::Deserialize;

use crate::AppState;
use crate::api_err;
use crate::routes::infra::{JobCtx, JobFlow};
use crate::{
    acoustid, album_shadow, albumsource, config, discogssource, matcher, musicbrainz, patches,
    recognize_mode, textsource,
};

#[derive(Debug, Deserialize)]
pub(crate) struct AcoustidLookupReq {
    track_id: i64,
    #[serde(default)]
    force: bool,
}

/// 重查选队：只挑需要重新评估的曲目。
///
/// 历史实现读的是已废弃的 `scrape.prop.<id>` preference key；当前主存储是
/// `scrape_proposal`。选队口径与刮削 worker 一致：没有提案行、已过退避期的
/// failed、或未重排过的 fingerprint-miss noop。failed 必须同时满足
/// `retry_count < 5` 与 `next_retry_at <= unixepoch()`，否则 recheck 会绕过
/// worker 的退避、白耗配额。源繁忙时 recheck 会把曲目暂留 pending
/// （payload `error=true` + 空 proposals），恢复后也要能重查；带真实建议的
/// pending / accepted / dismissed 已有结论，不再浪费配额。
fn recheck_todo_ids(conn: &rusqlite::Connection) -> Result<Vec<i64>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT t.id FROM track t
             JOIN fingerprint f ON f.track_id = t.id AND f.kind = 'chromaprint'
             WHERE NOT EXISTS (
                 SELECT 1 FROM scrape_proposal sp WHERE sp.track_id = t.id
             ) OR EXISTS (
                 SELECT 1 FROM scrape_proposal sp
                 WHERE sp.track_id = t.id AND (
                     (sp.status = 'failed'
                        AND sp.retry_count < 5
                        AND sp.next_retry_at <= unixepoch())
                     OR (sp.status = 'noop'
                         AND sp.fp_miss_retried = 0
                         AND COALESCE(json_extract(sp.payload, '$.fingerprint_miss'), 0) = 1)
                     OR (sp.status = 'pending'
                         AND COALESCE(json_extract(sp.payload, '$.error'), 0) = 1
                         AND COALESCE(json_array_length(sp.payload, '$.proposals'), 0) = 0)
                 )
             )
             ORDER BY t.id LIMIT 200",
        )
        .map_err(|e| e.to_string())?;
    stmt.query_map([], |r| r.get::<_, i64>(0))
        .and_then(|it| it.collect::<Result<Vec<_>, _>>())
        .map_err(|e| e.to_string())
}

/// scrape-recheck 收尾：暂停/取消是用户显式动作，不能被正常收尾覆盖成 done。
///
/// 原实现是 `CASE WHEN status='paused' THEN 'paused' ELSE 'done' END`：
/// 取消后线程看到 cancelled 退出，收尾 SQL 反而把终态改写成 done，
/// 任务中心谎报「已完成」（#419）。这里把 cancelled 与 paused 同等保留。
///
/// 但 `paused` 只在**还有剩余项**时才有意义：暂停恰好落在最后一项时，
/// 队列已经跑空，保留 paused 会让线程退出后 resume 永远停在 running
/// （M1）。因此 paused 且 `remaining == 0` 直接收尾 done；cancelled 是用户
/// 显式终态，任何剩余数都保留。
///
/// `remaining` 目前**不可达**：非繁忙路径带 paused 到达收尾时，队列必然已经
/// 跑空（remaining = 0）。保留该参数是防御性的——将来若引入「暂停后提前
/// 退出」等新路径，不必再改这条 CASE。
///
/// 繁忙超预算（`busy = true`）收尾成 **failed** 而不是 paused：此时队列非空、
/// 线程已退出，写 paused 会制造「能点恢复、却没有线程续跑」的死胡同，resume
/// 只改状态 → 永久 running（R2 / R-new）。`paused` 同样映射成 failed：繁忙退避
/// 期间用户点过暂停也一样——线程已经退出，没有任何线程能接「恢复」。
/// failed 是非 resume 态，界面不会给出恢复入口，与 error 文案「请稍后重新运行
/// 本任务」一致。
fn finish_recheck_job(
    conn: &rusqlite::Connection,
    job_id: i64,
    waited_secs: u64,
    busy: bool,
    remaining: i64,
) -> rusqlite::Result<()> {
    if busy {
        conn.execute(
            "UPDATE job SET status = CASE
                 WHEN status = 'cancelled' THEN 'cancelled'
                 WHEN status IN ('running', 'done', 'failed', 'paused') THEN 'failed'
                 ELSE status
             END,
             error = 'MusicBrainz 繁忙，等待 ' || ?2 || ' 秒仍未恢复，本轮已失败；请稍后重新运行本任务即可继续',
             heartbeat_at = unixepoch() WHERE id = ?1",
            params![job_id, waited_secs as i64],
        )?;
    } else {
        conn.execute(
            "UPDATE job SET status = CASE
                 WHEN status = 'cancelled' THEN 'cancelled'
                 WHEN status = 'paused' THEN
                     CASE WHEN ?3 > 0 THEN 'paused' ELSE 'done' END
                 WHEN status IN ('running', 'done', 'failed') THEN 'done'
                 ELSE status
             END,
             error = CASE WHEN ?2 > 0 THEN NULL ELSE error END,
             heartbeat_at = unixepoch() WHERE id = ?1",
            params![job_id, waited_secs as i64, remaining],
        )?;
    }
    Ok(())
}

/// 繁忙等待预算（秒）：源繁忙时最多等多久后收尾成 failed。
fn recheck_wait_budget() -> u64 {
    std::env::var("MT_SCRAPE_WAIT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(900)
}

/// tick 之后根据 job 当前状态决定本轮内层循环怎么走。
///
/// 只覆盖一种竞态：`ctx.tick()` 返回后、真正领取当前 track_id 之前，作业又被
/// 置为 paused。此时必须回到 tick 等恢复（`Repoll`），**不能**跳过或提前结束，
/// 否则会漏项（改成 `Stop` 会丢当前曲目，改成 `Proceed` 会在暂停态继续刮削）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AfterTick {
    /// status=running：处理当前曲目。
    Proceed,
    /// status=paused：回到内层循环顶部重新 tick，等恢复。
    Repoll,
    /// 其它（done/failed/cancelled/未知）：结束整批。
    Stop,
}

fn after_tick(status: &str) -> AfterTick {
    match status {
        "running" => AfterTick::Proceed,
        "paused" => AfterTick::Repoll,
        _ => AfterTick::Stop,
    }
}

/// `AfterTick` 落到两处调用点的控制转移。
///
/// 把「判定 → 控制」做成纯函数后，recheck/apply 两处 `match` 的是这个枚举，
/// 真值表单测即可覆盖 Repoll/Stop 的走向——不必等 `ctx.tick()` 在暂停时
/// 真的阻塞才能触发。下面每个变体都对应原先 call site 的一条 match 臂，
/// 生产行为逐字等价。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AfterTickFlow {
    /// 跳出内层循环，继续处理当前曲目（recheck 的 Proceed）。
    Break,
    /// 回到循环顶部重新 tick，等暂停恢复。
    Continue,
    /// recheck 的 Stop：跳出 `'items` 整批。
    BreakItems,
    /// apply 的 Proceed：不做控制转移，继续往下执行。
    Noop,
}

fn recheck_flow(d: AfterTick) -> AfterTickFlow {
    match d {
        AfterTick::Proceed => AfterTickFlow::Break,
        AfterTick::Repoll => AfterTickFlow::Continue,
        AfterTick::Stop => AfterTickFlow::BreakItems,
    }
}

fn apply_flow(d: AfterTick) -> AfterTickFlow {
    match d {
        AfterTick::Proceed => AfterTickFlow::Noop,
        AfterTick::Repoll => AfterTickFlow::Continue,
        AfterTick::Stop => AfterTickFlow::Break,
    }
}

/// tick 后读 job 状态的统一口径：查询失败一律按 running 继续。
///
/// 原先 recheck/apply 各自写 `unwrap_or_else(|_| "running".into())`，
/// 该 fallback 分支零覆盖。收敛成这个纯函数后，单测直接喂 `Err` 就能覆盖；
/// 两个 worker 仍使用同一口径，生产行为不变。
fn status_after_tick<F>(read: F) -> String
where
    F: FnOnce() -> Result<String, rusqlite::Error>,
{
    read().unwrap_or_else(|_| "running".to_string())
}

/// 执行 scrape-recheck 的剩余项。
///
/// 生命周期统一走 `JobCtx::tick()`：暂停时原地等待（期间保持心跳），恢复后
/// 从当前项继续；只有取消才退出。原来的手工循环在 status != running 时直接
/// `break`，线程退出后 `/api/jobs/{id}/resume` 只把库里的状态改回 running，
/// 没有任何线程回来领剩余项，用户看到「已恢复」但作业永久停住（#418）。
///
/// `propose` 可注入：生产路径传 [`propose_one`]，测试用假实现驱动暂停/恢复/
/// 取消，不必访问真实网络。
///
/// `budget` 是繁忙等待预算（秒）：超出即收尾成 failed（R2）。做成参数而不是
/// 运行时读环境变量，测试就不必改进程级环境变量。
fn run_recheck_worker<F>(
    db0: std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
    job_id: i64,
    todo: Vec<i64>,
    min_score: f64,
    budget: u64,
    mut propose: F,
) where
    F: FnMut(&rusqlite::Connection, i64, f64, bool) -> Result<ProposeOutcome, String>,
{
    let ctx = JobCtx {
        db: db0.clone(),
        job_id,
        flag: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        done: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };
    let mut done = 0i64;
    // 源整体繁忙（MB 5xx）：先等冷却结束再继续（不打断任务、不用人工恢复），
    // 等超预算才收工（收尾成 failed，R2）。
    let mut busy = false;
    let mut waited_secs: u64 = 0;
    let total_items = todo.len() as i64;
    // 收尾时还有多少项没处理：暂停落在最后一项时 remaining=0，不能保留 paused。
    let mut remaining_after = total_items;
    'items: for (idx, track_id) in todo.into_iter().enumerate() {
        // 内层循环只处理一种竞态：tick 返回后、真正领取前又被暂停。
        // 此时回到 tick 等恢复，不能 `continue` 掉当前 track_id（会漏项）。
        loop {
            if ctx.tick() == JobFlow::Cancelled {
                break 'items;
            }
            let status = {
                let Ok(conn) = db0.lock() else { break 'items };
                status_after_tick(|| {
                    conn.query_row(
                        "SELECT status FROM job WHERE id = ?1",
                        params![job_id],
                        |r| r.get(0),
                    )
                })
            };
            match recheck_flow(after_tick(&status)) {
                AfterTickFlow::Break | AfterTickFlow::Noop => break,
                AfterTickFlow::Continue => continue,
                AfterTickFlow::BreakItems => break 'items,
            }
        }
        // 繁忙时在同一个曲目上重试：等冷却结束再打，而不是整批退出
        let wait_ctx = ctx.clone();
        let Some(outcome) = with_busy_retry(
            || {
                let Ok(conn) = db0.lock() else {
                    return Err("数据库暂时不可用".to_string());
                };
                propose(&conn, track_id, min_score, true)
            },
            |secs| std::thread::sleep(std::time::Duration::from_secs(secs)),
            move || wait_ctx.tick() == JobFlow::Continue,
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
            break 'items;
        };
        waited_secs = waited_secs.saturating_add(1);

        let (payload, score) = match outcome {
            Ok(out) => {
                let mut v = out.to_payload();
                v["rechecked"] = serde_json::json!(true);
                v["at"] = serde_json::json!(
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0)
                );
                (v.to_string(), out.score)
            }
            Err(e) if is_busy_error(&e) => {
                // 源整体繁忙：这一首不是"刮削失败"，保持 pending 等恢复后重查，
                // 并跳出循环（继续打只会白等到冷却结束）。
                tracing::warn!(track_id, error = %e, "scrape-recheck 源繁忙，本轮失败，请稍后重新运行");
                busy = true;
                (
                    serde_json::json!({
                        "ok": false, "error": true, "proposals": [], "reason": e,
                        "retryable": true
                    })
                    .to_string(),
                    None,
                )
            }
            Err(e) => {
                tracing::warn!(track_id, error = %e, "scrape-recheck item failed");
                (
                    serde_json::json!({ "ok": false, "error": true, "proposals": [], "reason": e })
                        .to_string(),
                    None,
                )
            }
        };
        if let Ok(conn) = db0.lock() {
            // 和 worker / 手动查询用同一个状态函数：ok=false 但 proposals 非空
            // 是 Review 建议（pending），不是 failed。
            let parsed = serde_json::from_str::<serde_json::Value>(&payload)
                .unwrap_or(serde_json::Value::Null);
            let fp_miss = parsed
                .get("fingerprint_miss")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let status = if busy {
                "pending"
            } else {
                proposal_status(&parsed)
            };
            let _ = conn.execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, retry_count, next_retry_at, fp_miss_retried, updated_at)
                 VALUES (?1, ?2, ?3, ?4, 0, 0, 0, unixepoch())
                 ON CONFLICT(track_id) DO UPDATE SET
                   status = excluded.status, score = excluded.score,
                   payload = excluded.payload,
                   retry_count = CASE WHEN excluded.status = 'failed'
                                      THEN scrape_proposal.retry_count + 1 ELSE 0 END,
                   next_retry_at = 0,
                   fp_miss_retried = CASE WHEN excluded.status = 'noop' AND ?5
                                          THEN 1 ELSE 0 END,
                   updated_at = unixepoch()",
                params![track_id, status, score, payload, fp_miss],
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
        remaining_after = total_items - idx as i64 - 1;
    }
    if let Ok(conn) = db0.lock() {
        let _ = finish_recheck_job(&conn, job_id, waited_secs, busy, remaining_after);
    }
    tracing::info!(job_id, done, "scrape-recheck finished");
}

/// 批量强制重查：把此前「没匹配到」的曲目忽略缓存重新查一遍。
/// 交给后台任务，避免逐首点击；结果照常写成建议记录。
pub(crate) async fn api_scrape_recheck(State(st): State<AppState>) -> Response {
    let db0 = st.db.clone();
    let todo: Vec<i64> = {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        match recheck_todo_ids(&conn) {
            Ok(v) => v,
            Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e),
        }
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
        run_recheck_worker(
            db0,
            job_id,
            todo,
            min_score,
            recheck_wait_budget(),
            propose_one,
        );
    });
    Json(serde_json::json!({ "ok": true, "queued": total, "job": "scrape-recheck" }))
        .into_response()
}

/// 从提案 payload 里读候选分差（`margin`，top1 − top2）。
///
/// 旧提案（以及纯文本源只有一条命中时）可能没有这个键——返回 `None`，
/// 写入侧据此**不加覆盖闸**，与改动前逐字一致。
fn proposal_margin(payload: &str) -> Option<f64> {
    serde_json::from_str::<serde_json::Value>(payload)
        .ok()?
        .get("margin")?
        .as_f64()
}

/// 一个批次是否还能领取下一首。processed 统计所有已抢占项：
/// 成功、失败、noop 与被门控拦下都占额度，避免失败项绕过 cap。
fn batch_slot_available(total: i64, processed: i64) -> bool {
    processed >= 0 && processed < total
}

/// 批次结束时：只要存在写入失败就不要谎报 done。
fn batch_final_status(failed_items: i64) -> &'static str {
    if failed_items > 0 { "failed" } else { "done" }
}

/// 单个提案写回后的落库状态：写失败必须落 `failed` 让 worker 退避重试，
/// 不能与「建议值与库值一致」的 noop 混在一起。
///
/// `written` 与 `kept_for_review` 同时为真 = **部分写入**：有字段写进去了，
/// 也有字段被分级/精度拦下。这时状态必须是 `pending`，因为被拦下的字段
/// 正挂在同一行的待确认提案里——记 accepted 会让它们再也看不到。
fn batch_item_status(written: bool, kept_for_review: bool, failed: bool) -> &'static str {
    if failed {
        "failed"
    } else if written && !kept_for_review {
        "accepted"
    } else if kept_for_review {
        "pending"
    } else {
        "noop"
    }
}

/// 落库 payload：`error=true` 让 `proposal_status()` 判为 failed，
/// `error_message` 保留可读原因（既有安全语义：锁/只读拒绝不产生部分写入）。
fn batch_item_payload(written: bool, error: Option<&str>, at: i64) -> serde_json::Value {
    match error {
        Some(e) => serde_json::json!({
            "ok": false, "proposals": [], "accepted": false,
            "error": true, "error_message": e, "at": at,
        }),
        None => serde_json::json!({
            "ok": true, "proposals": [], "accepted": written,
            "error": false, "at": at,
        }),
    }
}

/// 写失败时把错误**合并进原 payload**，而不是用空 proposals 整体替换。
/// 原提案（字段级建议 / score / reason）必须留下：`retry-failed` 只翻状态、
/// 不重建 payload，复核队列按 `$.proposals` 过滤；清空后重试项不可见，
/// 再次 apply 又因空 changes 落 noop（#72 / PR #70 F-70-1）。
/// `proposal_status()` 先判 `error`，所以保留提案不影响失败判定。
fn batch_item_payload_with_error(original: &str, error: &str, at: i64) -> serde_json::Value {
    let mut payload: serde_json::Value = match serde_json::from_str(original) {
        Ok(v) => v,
        Err(_) => return batch_item_payload(false, Some(error), at),
    };
    let Some(obj) = payload.as_object_mut() else {
        return batch_item_payload(false, Some(error), at);
    };
    obj.insert("ok".to_string(), serde_json::Value::Bool(false));
    obj.insert("accepted".to_string(), serde_json::Value::Bool(false));
    obj.insert("error".to_string(), serde_json::Value::Bool(true));
    obj.insert(
        "error_message".to_string(),
        serde_json::Value::String(error.to_string()),
    );
    obj.insert("at".to_string(), serde_json::json!(at));
    payload
}

/// 部分写入后把 payload 里**已经写进库**的字段从 `proposals` 剔除（#813）。
///
/// 只换 `proposals`；`margin` / `top_score` / `score` / `reason` 等顶层字段原样保留 ——
/// 分差是下一轮覆盖闸的唯一依据，收窄时重建 payload 把它抹掉，低分差覆盖就会在
/// 第二轮直接写库（`apply_all_low_margin_overwrite_survives_second_round` 盯着这一条）。
///
/// 为什么不是「改复核页过滤」：payload 是权威数据源，修在产生它的地方，
/// 别让每个消费方各自猜「这条是不是已经生效了」。
fn narrow_payload_dropping_fields(original: &str, drop: &[&str]) -> Option<String> {
    let mut payload: serde_json::Value = serde_json::from_str(original).ok()?;
    let obj = payload.as_object_mut()?;
    let proposals = obj.get("proposals")?.as_array()?.clone();
    let kept: Vec<serde_json::Value> = proposals
        .into_iter()
        .filter(|p| {
            !p.get("field")
                .and_then(|f| f.as_str())
                .is_some_and(|f| drop.contains(&f))
        })
        .collect();
    obj.insert("proposals".to_string(), serde_json::Value::Array(kept));
    Some(payload.to_string())
}

/// 后台自动写入的结果（#1022）。只用于日志/测试，不对外暴露。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AutoApplyOutcome {
    /// 写库成功（待写盘）。
    Applied,
    /// 没有可改字段，标 noop。
    Noop,
    /// 被分级/精度/锁/歧义拦下，留在待复核。
    Kept,
    /// 不是 pending（已被别人领取或已处理）。
    NotPending,
    /// 当前生效级别是 L0：只建议，不写。
    LevelZero,
    /// 写入失败；提案留在 pending，等人工/重试。
    Error(String),
}

/// #1022：后台自动写入（只写库，不碰文件）。
///
/// 用户把自动化级别设到 L1+ 时，worker 产出建议后立即按同一套写入门控尝试落库。
/// 是否真的写仍由 `accept_proposal_with_conflicts` 决定：分级、置信度、候选分差、
/// 逐字段置信度、字段锁/业务锁、熔断、歧义都在那里；L0 直接不写。
///
/// 与「全部接受」共用同一个抢占状态（`applying`），避免后台 worker 和前台批量
/// 同时写同一首。
pub(crate) fn auto_apply_pending_proposal(
    conn: &rusqlite::Connection,
    track_id: i64,
) -> AutoApplyOutcome {
    if patches::requested_automation_level(conn, track_id) == 0 {
        return AutoApplyOutcome::LevelZero;
    }
    // 先抢占再写：与 apply-all 同一个状态机；抢不到说明已被别的线程处理。
    let taken = conn
        .execute(
            "UPDATE scrape_proposal SET status = 'applying', updated_at = unixepoch()
             WHERE track_id = ?1 AND status = 'pending'",
            params![track_id],
        )
        .unwrap_or(0);
    if taken == 0 {
        return AutoApplyOutcome::NotPending;
    }
    let row: Option<(String, Option<f64>)> = conn
        .query_row(
            "SELECT payload, score FROM scrape_proposal WHERE track_id = ?1",
            params![track_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    let Some((payload, score)) = row else {
        set_proposal_pending(conn, track_id);
        return AutoApplyOutcome::NotPending;
    };
    let Ok(payload_json) = serde_json::from_str::<serde_json::Value>(&payload) else {
        set_proposal_pending(conn, track_id);
        return AutoApplyOutcome::Error("提案 payload 不是合法 JSON".into());
    };
    let changes: Vec<mt_api::FieldChangeDto> = payload_json
        .get("proposals")
        .and_then(|p| p.as_array())
        .map(|arr| {
            arr.iter()
                // 与界面/「全部接受」一致：仅简繁差异默认跳过。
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
    if changes.is_empty() {
        let _ = conn.execute(
            "UPDATE scrape_proposal SET status = 'noop', updated_at = unixepoch()
             WHERE track_id = ?1",
            params![track_id],
        );
        return AutoApplyOutcome::Noop;
    }
    let conflicted_fields = conflict_fields(&payload_json);
    let proposal_source = payload_json
        .get("proposals")
        .and_then(|p| p.as_array())
        .and_then(|arr| {
            arr.iter()
                .find_map(|p| p.get("source").and_then(|s| s.as_str()))
        })
        .map(|s| s.to_string());
    let attempted_fields: Vec<String> = changes.iter().map(|c| c.field.clone()).collect();
    let res = {
        let req = patches::batch_accept_patch_request(
            conn,
            track_id,
            changes,
            score.unwrap_or(0.0),
            proposal_margin(&payload),
        );
        patches::accept_proposal_with_conflicts(
            conn,
            &req,
            Some("scrape"),
            &conflicted_fields,
            proposal_source.as_deref(),
        )
    };
    match res {
        Ok(w) if w.outcome == "written" => {
            let kept_for_review = w
                .skipped
                .iter()
                .any(|s| s.reason.starts_with("policy") || s.reason == "low_confidence");
            if kept_for_review {
                // 部分写入：已生效字段从待确认 payload 里剔除，被拦下的留下。
                let skipped_fields: Vec<&str> =
                    w.skipped.iter().map(|s| s.field.as_str()).collect();
                let written_fields: Vec<&str> = attempted_fields
                    .iter()
                    .map(|f| f.as_str())
                    .filter(|f| !skipped_fields.contains(f))
                    .collect();
                if !written_fields.is_empty() {
                    let current: Option<String> = conn
                        .query_row(
                            "SELECT payload FROM scrape_proposal WHERE track_id = ?1",
                            params![track_id],
                            |r| r.get(0),
                        )
                        .ok();
                    if let Some(narrowed) = current
                        .as_deref()
                        .and_then(|p| narrow_payload_dropping_fields(p, &written_fields))
                    {
                        let _ = conn.execute(
                            "UPDATE scrape_proposal SET payload = ?2, updated_at = unixepoch()
                             WHERE track_id = ?1",
                            params![track_id, narrowed],
                        );
                    }
                }
                set_proposal_pending(conn, track_id);
                AutoApplyOutcome::Kept
            } else {
                let _ = conn.execute(
                    "UPDATE scrape_proposal SET status = 'accepted', updated_at = unixepoch()
                     WHERE track_id = ?1",
                    params![track_id],
                );
                AutoApplyOutcome::Applied
            }
        }
        Ok(w) if w.outcome == "skipped" => {
            set_proposal_pending(conn, track_id);
            AutoApplyOutcome::Kept
        }
        Ok(_) => {
            let _ = conn.execute(
                "UPDATE scrape_proposal SET status = 'noop', updated_at = unixepoch()
                 WHERE track_id = ?1",
                params![track_id],
            );
            AutoApplyOutcome::Noop
        }
        Err(e) => {
            // 写入失败不标 failed：提案本身是有效的，标 failed 会让 worker 重算整首。
            // 留在 pending，用户可在任务中心/复核页手动重试。
            set_proposal_pending(conn, track_id);
            AutoApplyOutcome::Error(e.to_string())
        }
    }
}

fn set_proposal_pending(conn: &rusqlite::Connection, track_id: i64) {
    let _ = conn.execute(
        "UPDATE scrape_proposal SET status = 'pending', updated_at = unixepoch()
         WHERE track_id = ?1",
        params![track_id],
    );
}

/// 批量接受建议（ADR-0001：只写数据库，不碰音频文件）。
/// 交给后台任务跑，避免几百首时同步请求超时。
/// 进度写进 job（kind='scrape-apply'），可在任务中心暂停/取消。
pub(crate) async fn api_scrape_apply_all(State(st): State<AppState>) -> Response {
    // 批量接受建议同样只写数据库（ADR-0001），不碰音频文件 → 只读挂载下放行
    // （ADR-0003 / #574 A）。不放开的话「接受」能点、「全部接受」403，
    // 就是同一语义分两档。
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
        // 手动建行也要统一 tick 驱动：暂停 = 线程原地等待、恢复后续跑；
        // 取消只看库状态（这类作业没注册进 JobHub、没有 JobGuard 兜底）。
        // 直接 break 会让 resume 只改库状态、没人续跑（#418）。
        let ctx = JobCtx {
            db: db.clone(),
            job_id,
            flag: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            done: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let mut failed_items = 0i64;
        let mut processed = 0i64;
        // 本批已领取过的曲目：被门控拦下的项会留在 pending，若不排除就会在
        // 同一批里被反复领取——后面的轮次没有 margin（或干脆重算）就可能
        // 把刚才刻意拦下的覆盖写下去，还会把本批额度耗在同一首歌上。
        // 本批已领取过的曲目：被门控拦下的项会留在 pending，若不排除就会在
        // 同一批里被反复领取——既耗光本批额度，也可能在重取时把刻意拦下的覆盖写下去。
        let mut claimed: std::collections::HashSet<i64> = std::collections::HashSet::new();
        loop {
            if ctx.tick() == JobFlow::Cancelled {
                tracing::info!(job_id, "scrape-apply cancelled");
                break;
            }
            // 暂停/取消：读 job 状态
            let (status, keys): (String, Vec<(i64, String, f64)>) = {
                let Ok(conn) = db.lock() else { break };
                let st = status_after_tick(|| {
                    conn.query_row(
                        "SELECT status FROM job WHERE id = ?1",
                        params![job_id],
                        |r| r.get(0),
                    )
                });
                let mut list = Vec::new();
                if st == "running" {
                    // 本批已领取的用 json_each 排除（单个参数，不受 SQLite 变量上限约束）。
                    let claimed_json =
                        serde_json::to_string(&claimed.iter().copied().collect::<Vec<i64>>())
                            .unwrap_or_else(|_| "[]".to_string());
                    if let Ok(mut stmt) = conn.prepare(
                        // 带上 score：分级门控（L1 只补空、L2 精度门控）按它判定。
                        // 先按 updated_at 再按 score：最近一轮刚试过的保留项排到后面，
                        // 保留项多于单批上限时不会长期霸占窗口（低分项也能轮到）。
                        "SELECT track_id, payload, score FROM scrape_proposal
                         WHERE status = 'pending' AND payload IS NOT NULL
                           AND track_id NOT IN (SELECT value FROM json_each(?1))
                         ORDER BY updated_at ASC, score DESC LIMIT 1",
                    ) && let Ok(rows) = stmt.query_map(params![claimed_json], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, f64>(2)?,
                        ))
                    }) {
                        list = rows.filter_map(Result::ok).collect();
                    }
                }
                (st, list)
            };
            match apply_flow(after_tick(&status)) {
                AfterTickFlow::Noop => {}
                // tick 与读状态之间被暂停：回到 tick 等待，不丢在飞的这一轮。
                AfterTickFlow::Continue => continue,
                AfterTickFlow::Break | AfterTickFlow::BreakItems => {
                    tracing::info!(job_id, status = %status, "scrape-apply stopped");
                    break;
                }
            }
            // cap 是本批硬停止条件：不论前面是成功还是失败，都不再领取新任务。
            // 放在取消判断之后：用户已取消时不能把 job 覆盖回 done/failed。
            if !batch_slot_available(total, processed) {
                let Ok(conn) = db.lock() else { break };
                // 同一把锁内复查取消状态：用户可能在上一次读状态后取消了任务。
                let current_status: String = conn
                    .query_row(
                        "SELECT status FROM job WHERE id = ?1",
                        params![job_id],
                        |r| r.get(0),
                    )
                    .unwrap_or_else(|_| "running".to_string());
                if current_status == "paused" {
                    drop(conn);
                    continue;
                }
                if current_status != "running" {
                    break;
                }
                let final_status = batch_final_status(failed_items);
                let error = if failed_items > 0 {
                    format!("{failed_items} 首写入失败")
                } else {
                    String::new()
                };
                let _ = conn.execute(
                    "UPDATE job SET status = ?2, total = ?3, progress = ?4, error = ?5,
                     heartbeat_at = unixepoch() WHERE id = ?1",
                    params![job_id, final_status, processed, processed, error],
                );
                break;
            }
            let Some((track_id, value, score)) = keys.into_iter().next() else {
                // 队列跑空：只有全部成功才算完成，有失败就如实标记 failed
                let Ok(conn) = db.lock() else { break };
                let current_status: String = conn
                    .query_row(
                        "SELECT status FROM job WHERE id = ?1",
                        params![job_id],
                        |r| r.get(0),
                    )
                    .unwrap_or_else(|_| "running".to_string());
                if current_status == "paused" {
                    drop(conn);
                    continue;
                }
                if current_status != "running" {
                    break;
                }
                let final_status = batch_final_status(failed_items);
                let _ = conn.execute(
                    "UPDATE job SET status = ?2, total = ?3, error = ?4, heartbeat_at = unixepoch()
                     WHERE id = ?1",
                    params![
                        job_id,
                        final_status,
                        processed,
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
                    continue; // 已被别的线程抢走，不计本批额度
                }
                // 抢占即占一个名额：后续无论 written / skipped / noop / failed
                // 都不再领取新项，进度也按真实已处理数展示。
                processed += 1;
                claimed.insert(track_id);
            }
            let proposal_payload: Option<serde_json::Value> = serde_json::from_str(&value).ok();
            let changes: Vec<mt_api::FieldChangeDto> = proposal_payload
                .as_ref()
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
            // 多源冲突未解决时不许自动覆盖已有字段（#99）：写盘侧只认这个字段名单，
            // 判定口径与复核页的 `annotate_conflicts` 相同（见 `conflict_fields`）。
            let conflicted_fields = proposal_payload
                .as_ref()
                .map(conflict_fields)
                .unwrap_or_default();
            // 产生这批建议的数据源：抽检分档键与「按档熔断」查表必须用同一个字符串
            // （#10 AC3）。以前抽检从 `tag_field_source` 猜源名、闸门按 `policy-L<n>` 查，
            // 两边永远对不上，按档降级在生产上等于没实现。
            let proposal_source = proposal_payload
                .as_ref()
                .and_then(|v| v.get("proposals"))
                .and_then(|p| p.as_array())
                .and_then(|arr| {
                    arr.iter()
                        .find_map(|p| p.get("source").and_then(|s| s.as_str()))
                })
                .map(|s| s.to_string());

            let mut write_ok = false;
            // 真正写下去的才算「已接受」；被分级/精度拦下的要**留在待确认**，
            // 一个字节没写却记 accepted，等于把这首的建议永久丢掉
            let mut kept_for_review = false;
            let mut write_error: Option<String> = None;
            // #813：部分写入后 payload 要收窄成「仍待处理」的字段。
            // `changes` 下面会被 move 进 `batch_accept_patch_request`，先把字段名留一份。
            let attempted_fields: Vec<String> = changes.iter().map(|c| c.field.clone()).collect();
            let mut skipped_fields: Vec<String> = Vec::new();
            let res = {
                let Ok(conn) = db.lock() else { break };
                // 自动写回不能冒充手动；请求字段（含 #47/#193 的当前生效级别：
                // 每库 > 全局，不能写死 L1）统一由 patches 的只读 seam 构造。
                // 字段锁、只读、ConfirmedPatch、Probation 仍由 accept_proposal 判定。
                let req = patches::batch_accept_patch_request_with_batch(
                    &conn,
                    track_id,
                    changes,
                    score,
                    proposal_margin(&value),
                    format!("scrape-apply-{job_id}"),
                );
                // ADR-0001：批量接受 = **接受建议**语义，只写数据库
                //（每首落一条标签级版本 + 置待写盘；写文件走「写入文件」动作）
                patches::accept_proposal_with_conflicts(
                    &conn,
                    &req,
                    Some("scrape"),
                    &conflicted_fields,
                    proposal_source.as_deref(),
                )
            };
            match res {
                Ok(w) if w.outcome == "written" => {
                    write_ok = true;
                    // 部分字段被分级/精度（含候选分差 margin）拦下时，也要留在待确认：
                    // 被拦下的字段刚由 accept_proposal 合并进同一行的 pending 提案，
                    // 这里若记 accepted，下一行 UPDATE 就把它们一起盖掉——
                    // 「一个字节没写却记 accepted，等于把建议永久丢掉」同样适用于部分写入。
                    if w.skipped
                        .iter()
                        .any(|s| s.reason.starts_with("policy") || s.reason == "low_confidence")
                    {
                        kept_for_review = true;
                        skipped_fields = w.skipped.iter().map(|s| s.field.clone()).collect();
                        tracing::info!(
                            track_id,
                            skipped = w.skipped.len(),
                            "scrape-apply: 部分字段被拦下，保留待确认"
                        );
                    }
                    tracing::info!(track_id, "scrape-apply item ok");
                }
                Ok(w) if w.outcome == "skipped" => {
                    // 所有字段都被分级/精度拦下：没有写入，**不能记 accepted**，
                    // 状态留 pending 让它回到复核队列
                    kept_for_review = true;
                    skipped_fields = w.skipped.iter().map(|s| s.field.clone()).collect();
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
                    write_error = Some(e.to_string());
                    tracing::warn!(track_id, error = %e, "scrape-apply item failed");
                }
            }
            // 标记为已处理而不是删除：删掉 key 会让后台 worker 认为这首没刮过，
            // 立刻重算一遍，形成"应用→重算→再应用"的循环。
            if let Ok(conn) = db.lock() {
                let at = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                // 失败时把可读错误写回 payload：proposal_status() 依它判 failed，
                // worker 才能按既有 retry_count / next_retry_at 退避重试。
                // 成功/noop 不覆盖 payload，保留原提案供复核界面查看。
                if let Some(err) = write_error.as_deref() {
                    let payload = batch_item_payload_with_error(&value, err, at);
                    let _ = conn.execute(
                        "UPDATE scrape_proposal SET payload = ?2, retry_count = retry_count + 1,
                          next_retry_at = unixepoch() + min(60 * (1 << min(coalesce(retry_count, 0), 6)), 3600),
                          updated_at = unixepoch()
                         WHERE track_id = ?1",
                        params![track_id, payload.to_string()],
                    );
                } else if kept_for_review {
                    // #813：**部分写入**（有字段写进库、也有字段被拦下）时，payload 里
                    // 还留着已经生效的那些 proposal，`from` 是写入前的旧值。复核队列的取数
                    // 口径是 `status='pending' AND json_array_length(payload,'$.proposals')>0`，
                    // 于是已生效字段被当成「待确认」再列一遍（`with_proposals` 计数也被放大）：
                    // 用户以为还有事没做完，实际再点一次只是 no-op。
                    //
                    // 只剔除**已经写进库**的字段（attempted − skipped），被拦下的那些留着。
                    // accepted / noop 不进这个分支：它们的 payload 必须与写入前逐字相同。
                    let written_fields: Vec<&str> = attempted_fields
                        .iter()
                        .map(|f| f.as_str())
                        .filter(|f| !skipped_fields.iter().any(|s| s == f))
                        .collect();
                    if !written_fields.is_empty() {
                        let current: Option<String> = conn
                            .query_row(
                                "SELECT payload FROM scrape_proposal WHERE track_id = ?1",
                                params![track_id],
                                |r| r.get(0),
                            )
                            .ok();
                        // 从库里**当前**payload 收窄，不用上面读到的 `value`：
                        // 被拦下的字段刚由 `queue_for_review` 合并进这一行。
                        if let Some(narrowed) = current
                            .as_deref()
                            .and_then(|p| narrow_payload_dropping_fields(p, &written_fields))
                        {
                            let _ = conn.execute(
                                "UPDATE scrape_proposal SET payload = ?2, updated_at = unixepoch()
                                 WHERE track_id = ?1",
                                params![track_id, narrowed],
                            );
                            tracing::info!(
                                track_id,
                                written = written_fields.len(),
                                "scrape-apply: 已生效字段从待确认提案中剔除"
                            );
                        }
                    }
                }
                // ADR-0001：接受只写库 → 状态是 **accepted**（已接受，写库未写盘）；
                // applied 保留原义「文件已写入」（由「写入文件」动作标记）。
                // 写失败落 failed（沿用 worker 的 retry_count/next_retry_at 退避），
                // 绝不能落 noop——那会让写盘/锁/版本链失败看起来像「无需修改」。
                let status = batch_item_status(write_ok, kept_for_review, write_error.is_some());
                let _ = conn.execute(
                    "UPDATE scrape_proposal SET status = ?2, updated_at = unixepoch()
                     WHERE track_id = ?1",
                    params![track_id, status],
                );
                let _ = conn.execute(
                    "UPDATE job SET progress = ?2, heartbeat_at = unixepoch() WHERE id = ?1",
                    params![job_id, processed],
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
    /// `group_by=album`：把已构建的扁平 `items` 按 `album_key` 聚合成 `groups`
    /// （每组 `{album, album_artist, count, max_risk}`），供界面「一次决策处理
    /// 同一张专辑的 N 首」使用。其余取值与不加该参数时行为完全一致（#988）。
    group_by: Option<String>,
}

/// 复核条目的「跳过原因」。
///
/// 三档优先级（高 → 低）：
/// 1. **顶层 `reason` 是 gate 码** —— 它是最近一次闸门命中的原因
///    （`patches::queue_for_review` 在「同字段已有刮削来源提案」时记到顶层，#823）；
/// 2. 字段级 reason 且该字段 `origin == "automation"` —— 分级拒写；
///    刮削来源的字段没有 origin，那种 reason 只是源备注，不能当 gate 码展示；
/// 3. 顶层 `reason` 的其余取值 —— 来源标签（「文本召回」），首次刮削就是它。
///
/// 第 1 档必须排在第 2 档之前：同一首曲目里只要还有**别的字段**带着上一轮的自动化
/// gate 码，先跑第 2 档就会命中它并返回，把本轮刚记到顶层的码遮住 —— 复核页于是
/// 显示的是那个字段的旧码（#827）。
pub(crate) fn reason_of(payload: &serde_json::Value, props: &[serde_json::Value]) -> String {
    let top = payload
        .get("reason")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty());
    // 顶层 gate 码 = 本轮命中；任何字段上的旧码都不该把它顶掉。
    if let Some(reason) = top.filter(|s| crate::patches::is_gate_code(s)) {
        return reason.to_string();
    }
    props
        .iter()
        .find_map(|p| {
            // 只有 queue_for_review 写的字段才带 origin=automation；
            // 刮削来源提案里的 reason 是源备注，不能当 gate 码展示。
            if p.get("origin").and_then(|v| v.as_str()) == Some("automation") {
                p.get("reason")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
            } else {
                None
            }
        })
        .map(str::to_string)
        .or_else(|| top.map(str::to_string))
        .unwrap_or_default()
}

/// 给复核队列的每条提案补「多源冲突」视图字段（#99 窄切片）。
///
/// `merge_by_field` / `collect_multi_source_evidence` 只负责**完整保留**证据：
/// 落选来源的值放在 `alternatives` 里，同值候选也留（那是「两个源同意」的证据）。
/// 哪些备选算「不同值」必须用项目唯一的归一化判定——`mt_core::score::normalize`
/// 会统一简繁、全角、标点、空白与大小写；前端另写一份的话，「Abbey Road」和
/// 「Abbey Road!」会被误报成两个答案。
///
/// 只加在 API 视图里，**不改持久化 payload**：旧记录也能得到一致判定。
/// `conflict_alternatives` 为空 = 没有分歧；非空 = 这条提案有其它来源的不同值。
pub(crate) fn annotate_conflicts(props: &mut [serde_json::Value]) {
    for p in props.iter_mut() {
        let chosen = p
            .get("to")
            .and_then(|v| v.as_str())
            .map(mt_core::score::normalize)
            .unwrap_or_default();
        let mut conflicts: Vec<serde_json::Value> = Vec::new();
        if !chosen.is_empty()
            && let Some(alts) = p.get("alternatives").and_then(|v| v.as_array())
        {
            for a in alts {
                let Some(value) = a.get("to").and_then(|v| v.as_str()) else {
                    continue;
                };
                let norm = mt_core::score::normalize(value);
                // 空值没有信息量；归一化后同值是「同意」，不是冲突。
                if norm.is_empty() || norm == chosen {
                    continue;
                }
                let source = a.get("source").and_then(|v| v.as_str()).unwrap_or("?");
                if conflicts
                    .iter()
                    .any(|c| c["source"] == source && c["value"] == value)
                {
                    continue;
                }
                conflicts.push(serde_json::json!({ "source": source, "value": value }));
            }
        }
        if let Some(obj) = p.as_object_mut() {
            obj.insert(
                "conflict_alternatives".to_string(),
                serde_json::Value::Array(conflicts),
            );
        }
    }
}

/// 提案 payload 里「多源确实不同值」的字段（#99 自动写入闸）。
///
/// 与 `annotate_conflicts` 用同一归一化口径（`mt_core::score::normalize`）：
/// `to` 与 `alternatives[].to` 归一化后不相等才算冲突，同值只是「两个源同意」的证据，
/// 空值没有信息量。**不读** `conflict_alternatives` 视图字段——那是 API 层加的，
/// 持久化 payload 里没有，旧记录也要能判。
///
/// 返回字段名给写盘侧（`accept_proposal_with_conflicts`）：冲突未解决时不许自动覆盖。
pub(crate) fn conflict_fields(payload: &serde_json::Value) -> Vec<String> {
    let mut fields: Vec<String> = Vec::new();
    let Some(props) = payload.get("proposals").and_then(|p| p.as_array()) else {
        return fields;
    };
    for p in props {
        let Some(field) = p.get("field").and_then(|f| f.as_str()) else {
            continue;
        };
        let chosen = p
            .get("to")
            .and_then(|v| v.as_str())
            .map(mt_core::score::normalize)
            .unwrap_or_default();
        if chosen.is_empty() {
            continue;
        }
        let conflicting = p
            .get("alternatives")
            .and_then(|a| a.as_array())
            .is_some_and(|alts| {
                alts.iter().any(|a| {
                    a.get("to")
                        .and_then(|v| v.as_str())
                        .map(|v| {
                            let norm = mt_core::score::normalize(v);
                            !norm.is_empty() && norm != chosen
                        })
                        .unwrap_or(false)
                })
            });
        if conflicting && !fields.iter().any(|f| f.as_str() == field) {
            fields.push(field.to_string());
        }
    }
    fields
}

/// 提案 payload 里的「不确定」标记（`ambiguous`）。
///
/// 风险分本来就有一项「已在待确认里标记过不确定」（`matcher::review_risk` 的
/// `ambiguous` 形参），但两条生产路径曾都传死 `false` —— 这一项于是永远不生效，
/// 歧义条目与普通条目拿同样的风险分、排不到队列前面（#839；#1「风险分里的
/// 「歧义」权重恒为 0」）。判据只此一份，回填与展示兜底两处共用。
/// 旧 payload 没有这个键、或值不是布尔（手工编辑过）时按 `false`：缺键不能凭空
/// 升高风险，否则老数据会集体插队。
fn payload_ambiguous(payload: &serde_json::Value) -> bool {
    payload
        .get("ambiguous")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

/// #343 选项 C：把 `scrape_proposal.risk` 回填成与 `matcher::review_risk` 一致的值。
///
/// 只处理「待确认且有建议」的行——队列看不到的行不需要风险分。`score` / `payload`
/// 变更时由迁移里的触发器把 `risk` 置空，所以这里只做增量回填（每次最多 500 行，
/// 直到没有 NULL）。公式仍只有 Rust 这一份，SQL 侧不复制。
fn ensure_review_risk(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    loop {
        let rows: Vec<(i64, Option<f64>, Option<String>)> = {
            let mut stmt = conn.prepare(
                "SELECT track_id, score, payload FROM scrape_proposal
                 WHERE status = 'pending' AND risk IS NULL
                   AND CASE WHEN json_valid(payload)
                            THEN coalesce(json_array_length(payload, '$.proposals'), 0)
                            ELSE 0 END > 0
                 LIMIT 500",
            )?;
            let it = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            it.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if rows.is_empty() {
            return Ok(());
        }
        for (track_id, score, payload) in rows {
            let payload_json = payload
                .as_deref()
                .and_then(|p| serde_json::from_str::<serde_json::Value>(p).ok())
                .unwrap_or(serde_json::Value::Null);
            let mut props = payload_json
                .get("proposals")
                .and_then(|x| x.as_array())
                .cloned()
                .unwrap_or_default();
            // 与展示/排序同一口径：风险看的是「多源冲突视图」之后的提案。
            annotate_conflicts(&mut props);
            let risk = matcher::review_risk(score, &props, payload_ambiguous(&payload_json));
            conn.execute(
                "UPDATE scrape_proposal SET risk = ?2 WHERE track_id = ?1",
                params![track_id, risk],
            )?;
        }
    }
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
    // #343 选项 C：风险落成列后，排序与分页都交给 SQL 对全表做；
    // 先把 score/payload 变更过的行按同一 Rust 公式补齐风险分。
    if let Err(e) = ensure_review_risk(&conn) {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string());
    }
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
        "SELECT sp.track_id, sp.score, sp.payload, sp.risk, sp.updated_at,
                COALESCE(tg.title,''), COALESCE(tg.artist,''), COALESCE(tg.album,''),
                COALESCE(NULLIF(tg.album_artist,''), tg.artist, '')
         FROM scrape_proposal sp
         JOIN track t ON t.id = sp.track_id
         LEFT JOIN tag tg ON tg.track_id = t.id
         WHERE sp.status = 'pending'
           AND CASE WHEN json_valid(sp.payload)
                    THEN coalesce(json_array_length(sp.payload, '$.proposals'), 0)
                    ELSE 0 END > 0
           AND (?1 IS NULL OR sp.track_id = ?1)
         ORDER BY sp.risk DESC, sp.score DESC, sp.track_id
         LIMIT ?2 OFFSET ?3",
    ) {
        Ok(s) => s,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };
    // 一行：track_id, score, payload, risk, updated_at, title, artist, album, album_artist
    type ProposalRow = (
        i64,
        Option<f64>,
        Option<String>,
        Option<f64>,
        i64,
        String,
        String,
        String,
        String,
    );
    let rows: Vec<ProposalRow> = stmt
        .query_map(params![q.track_id, limit, offset], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
            ))
        })
        .and_then(|it| it.collect::<Result<Vec<_>, _>>())
        .unwrap_or_default();
    // #988：只在 `group_by=album` 时才给每行注入 `album_artist`，保证**不加参数时
    // 响应与 base 逐键一致**（base 的 items 没有 `album_artist`）——组标签需要它，
    // 但不能让 no-group_by 响应凭空多一个键（issue 验收「行为不变」）。
    let group_by_album = q.group_by.as_deref() == Some("album");
    let mut items = Vec::new();
    for (track_id, score, payload, stored_risk, updated_at, title, artist, album, album_artist) in
        rows
    {
        let payload_json = payload
            .as_deref()
            .and_then(|p| serde_json::from_str::<serde_json::Value>(p).ok())
            .unwrap_or(serde_json::Value::Null);
        let props = payload_json
            .get("proposals")
            .and_then(|x| x.as_array())
            .cloned()
            .unwrap_or_default();
        if props.is_empty() {
            continue;
        }
        // #99：多源冲突的视图字段（归一化在 Rust 侧，只此一份）。
        let mut props = props;
        annotate_conflicts(&mut props);
        // 风险来自持久化列（#343 选项 C）。回填后不应为 NULL；兜底仍用同一公式，
        // 不引入第二份口径。
        let risk = stored_risk.unwrap_or_else(|| {
            matcher::review_risk(score, &props, payload_ambiguous(&payload_json))
        });
        let signal = |key: &str| {
            payload_json
                .get(key)
                .cloned()
                .unwrap_or(serde_json::Value::Null)
        };
        // #11：复用专辑级锁的规范 album_key（album_artist + album），
        // 不另造一套分隔符 / 归一化；无专辑时给 null，界面各自成组，不把分隔符泄漏给前端。
        let album_key = (!album.trim().is_empty())
            .then(|| crate::locks::album_key(Some(&album_artist), Some(&album)));
        // 跳过原因统一由 reason_of 判定：只有 origin=automation 的字段级 reason
        // 才是 gate 码，其余回退到顶层来源标签。
        let reason = reason_of(&payload_json, &props);
        let mut item = serde_json::json!({
            "track_id": track_id,
            "score": score,
            "risk": risk,
            // #842：这条建议（待确认行）最后一次被产出的时间，epoch 秒。
            // 与「已处理」的 `resolved_at` 同一口径（同一个 `updated_at` 列），
            // 曲目详情页的「识别时间」据此显示，用户能看出建议是否陈旧。
            "updated_at": updated_at,
            "priority": priority_label(risk),
            "current": { "title": title, "artist": artist, "album": album },
            "proposals": props,
            "album_key": album_key,
            "reason": reason,
            "margin": signal("margin"),
            "ambiguous": signal("ambiguous"),
            "top_score": signal("top_score"),
            "second_score": signal("second_score"),
            // #655：七维 known 掩码。旧记录没有这个键 → null，界面按「无信号」处理，
            // 不能当成「七维全未知」（那会让老数据凭空多出七个半透明维度）。
            "known": signal("known"),
            // #7 AC1 / AC3：逐字段置信度（七维相似度，未知维为 null）。
            // 与 `known` 成对出现在 payload 里（见 `ProposeOutcome::to_payload`），
            // 这里只透传，不在服务端重算——界面据此回答「那一维到底有多像」。
            // 旧记录没有这个键 → null，界面退回「有/没有可比信息」，不凭空造数字。
            "field_confidence": signal("field_confidence"),
        });
        // #988：仅分组时导出 album_artist（与 album_key 同口径的 COALESCE 结果），
        // 供组标签使用；不加 group_by 时响应保持与 base 逐键一致。
        if group_by_album {
            item["album_artist"] = serde_json::Value::from(album_artist);
        }
        items.push(item);
    }
    // 分页已由 SQL 按 `risk DESC` 完成——这里不再排序/切片，
    // 否则只能得到「取到的这一页内部」排序，回到 #343 之前的窗口内排序。
    // total 用真实待确认数（原来返回 items.len()，和侧栏显示的数字对不上）
    let has_more = (offset + items.len() as i64) < total;
    // #988：`group_by=album` 时按 album_key 聚合；其余取值与不加参数行为完全一致
    // （响应**不含** `groups` 键，前端可据「键是否存在」判断是否分组）。
    let groups = (q.group_by.as_deref() == Some("album")).then(|| group_proposals_by_album(&items));
    let mut body = serde_json::json!({
        "items": items,
        "total": total,
        "limit": limit,
        "offset": offset,
        "has_more": has_more,
    });
    if let Some(g) = groups {
        body["groups"] = serde_json::Value::Array(g);
    }
    Json(body).into_response()
}

/// #988：把扁平 `items` 按 `album_key` 聚合成组。
///
/// 每组 `{album, album_artist, count, max_risk}`：`count` = 该专辑待确认曲目数，
/// `max_risk` = 组内最高风险（界面按组内最危险的一条决定处理优先级）。
/// 空 album（`album_key` 为 null）归一组，键用 `""`，`album`/`album_artist` 取
/// 第一行现值（组内通常一致；不一致时以第一条为准，不做启发式合并）。
/// 顺序按 `items` 首次出现的顺序（items 已按 `risk DESC` 排序），组间不再重排。
fn group_proposals_by_album(items: &[serde_json::Value]) -> Vec<serde_json::Value> {
    let mut groups: Vec<serde_json::Value> = Vec::new();
    let mut index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for item in items {
        let key = item
            .get("album_key")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let risk = item.get("risk").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let album = item
            .get("current")
            .and_then(|c| c.get("album"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let album_artist = item
            .get("album_artist")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if let Some(&idx) = index.get(&key) {
            let g = &mut groups[idx];
            g["count"] = serde_json::Value::from(g["count"].as_i64().unwrap_or(0) + 1);
            let cur_max = g["max_risk"].as_f64().unwrap_or(0.0);
            if risk > cur_max {
                g["max_risk"] = serde_json::Value::from(risk);
            }
        } else {
            index.insert(key.clone(), groups.len());
            groups.push(serde_json::json!({
                "album": album,
                "album_artist": album_artist,
                "count": 1,
                "max_risk": risk,
            }));
        }
    }
    groups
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
    /// #536 第 4 条：「已处理」只取最新 200 条，更早的记录在界面上永远看不到。
    /// 这里加 offset，让前端能翻到上限之后——与 `/api/scrape/proposals` 同一套分页口径。
    offset: Option<i64>,
}

pub(crate) async fn api_scrape_resolved(
    State(st): State<AppState>,
    Query(q): Query<ResolvedQuery>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    // 与 limit 一样夹到非负：负数在 SQLite 里等于「不跳过」，会静默退回第一页，
    // 前端据此算的「还有更多」就会与真实游标错位。
    let offset = q.offset.unwrap_or(0).max(0);
    let mut stmt = match conn.prepare(
        "SELECT sp.track_id, sp.score, sp.payload, sp.status, sp.updated_at,
                COALESCE(tg.title,''), COALESCE(tg.artist,''), COALESCE(tg.album,'')
         FROM scrape_proposal sp
         JOIN track t ON t.id = sp.track_id
         LEFT JOIN tag tg ON tg.track_id = t.id
         WHERE sp.status IN ('accepted','applied','dismissed')
         ORDER BY sp.updated_at DESC, sp.track_id DESC
         LIMIT ?1 OFFSET ?2",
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
        .query_map(params![limit, offset], |r| {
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

/// 「已处理」里把**忽略**掉的建议放回复核队列（#493 验收 2 后半「可恢复」）。
///
/// 恢复的边界（为什么只对 dismissed 开）：
/// - `dismissed` 只改过建议行自身，标签一个都没动 → 放回 `pending` 完全可逆；
/// - `accepted` / `applied` 已经把标签写进库（`applied` 还写了文件），把建议
///   翻回 `pending` 只会让队列重新显示一条**过期的** diff（原值已是新值），
///   用户照着接受也改不动任何东西。那类回退要走版本链（单曲页的版本回退），
///   属于写入门禁，不能在这里顺手做。
///
/// 因此这里返回 409 + 机器可读的 `reason`，界面据此给出「去单曲页回退」的出口，
/// 而不是给一个点了没用的按钮。
pub(crate) async fn api_scrape_restore(
    State(st): State<AppState>,
    Json(req): Json<DismissReq>,
) -> Response {
    // 只读挂载只拦「改音频文件」的写（#313 / ADR-0003）：恢复只改建议行状态，
    // 标签与文件一个都不碰，所以这里不设 403 闸——与同一页的 dismiss 同口径。
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let current: Option<String> = match conn.query_row(
        "SELECT status FROM scrape_proposal WHERE track_id = ?1",
        params![req.track_id],
        |r| r.get(0),
    ) {
        Ok(s) => Some(s),
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };
    let Some(status) = current else {
        return api_err(StatusCode::NOT_FOUND, 4, "这条建议已不在库里");
    };
    match status.as_str() {
        // 幂等：已经是待确认，重复点不算错
        "pending" => Json(serde_json::json!({
            "ok": true,
            "track_id": req.track_id,
            "restored": false,
            "status": "pending",
        }))
        .into_response(),
        "dismissed" => {
            match conn.execute(
                "UPDATE scrape_proposal SET status = 'pending', updated_at = unixepoch()
                 WHERE track_id = ?1 AND status = 'dismissed'",
                params![req.track_id],
            ) {
                Ok(n) if n > 0 => Json(serde_json::json!({
                    "ok": true,
                    "track_id": req.track_id,
                    "restored": true,
                    "status": "pending",
                }))
                .into_response(),
                // 并发下别人先改走了：不假装成功
                Ok(_) => api_err(StatusCode::CONFLICT, 5, "状态已变化，请刷新后重试"),
                Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
            }
        }
        // 已写库 / 已写盘：标签已经落地，翻回 pending 只会显示过期 diff
        other => resp_err_json(
            StatusCode::CONFLICT,
            "already_resolved",
            other,
            "这条建议已经写入标签，不能再放回复核队列；要改回去请在单曲页用版本回退",
        ),
    }
}

/// 带机器可读字段的错误体：界面靠 `reason` 决定显示哪个出口，不解析散文。
fn resp_err_json(status: StatusCode, reason: &str, resolved_as: &str, msg: &str) -> Response {
    (
        status,
        Json(serde_json::json!({
            "ok": false,
            "error": true,
            "reason": reason,
            "resolved_as": resolved_as,
            "message": msg,
        })),
    )
        .into_response()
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
        // 生效的并行路数（1–16）：用户看到「预计还要」时能对上实际并发，
        // 不用去设置页猜自己填的值有没有被夹住。
        "threads": crate::config::scrape_threads(),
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

/// 单曲提案结果。
///
/// `fingerprint_miss` 写进 payload：worker 据此把「指纹没命中、文本也没救回来」
/// 的 noop 重排一次，避免 AcoustID 刚补齐覆盖时永久 noop。
pub(crate) struct ProposeOutcome {
    pub ok: bool,
    pub score: Option<f64>,
    pub proposals: Vec<musicbrainz::Proposal>,
    /// 非选中源独有字段的候选证据（#98 / #116）。
    ///
    /// 唯一出口是 `to_payload`：payload 会被持久化到 `scrape_proposal.payload`，
    /// 也随刮削接口回传，所以 evidence 是「存得下、看得到」的观测数据。
    /// 消费方待 #99（产品决策，尚未实现）：当前没有任何写入路径读它——
    /// 它不在 `proposals` 写盘集合里，不参与 ConfirmedPatch 自动写入。
    /// 注意：这与 mt-api 的 `FieldEvidenceDto` / `matcher::FieldEvidence`
    /// 是两套不同的模型，别因为有同名字段就以为这里已有消费方。
    pub evidence: Vec<mt_core::FieldCandidate>,
    pub reason: Option<String>,
    pub fingerprint_miss: bool,
    /// 统一识别 seam 给出的机器可读信号；None 表示未知，不能当 0 或 false 消费。
    pub margin: Option<f64>,
    pub ambiguous: Option<bool>,
    pub top_score: Option<f64>,
    pub second_score: Option<f64>,
    /// 逐维「有没有可比信息」的 known 掩码（#655 / 父单 #7）。
    ///
    /// 顺序与 `mt_core::score::ScoreBreakdown::known` 完全一致：
    /// 标题 / 艺术家 / 专辑 / 时长 / 曲序 / 源可信度 / 年份。
    /// `None` = 这一轮根本没走到统一打分（没有候选、或候选被丢弃前），
    /// 不能当成「七维全未知」消费——那是「打过分且每一维都没信息」，语义不同。
    ///
    /// 存在的理由：payload 里 `score` 是个裸数，用户看不出那个 0.5 是
    /// 「中性缺值」还是「真的一半像」（#1 User Story 16）。`/api/match` 侧
    /// 早已有同样的七维 known（`routes/misc.rs` 的 `score_breakdown`），
    /// 提案侧缺这一份，于是复核页没法解释「为什么」。
    pub known: Option<[bool; 7]>,
    /// 逐字段置信度（七维相似度 0–1），顺序与 `known` 完全一致（#7 AC1）。
    ///
    /// 与 `known` 同时给出、同时缺席：两者都来自同一份
    /// `mt_core::score::ScoreBreakdown`，分开存会让「有掩码没分数」这种
    /// 半截状态出现。**未知维不能直接暴露引擎里的中性占位 0.5**——那正是
    /// 用户把「缺值」误读成「一半像」的来源；`to_payload` 按 `known`
    /// 把未知维写成 null，与 `/api/match` 的 `score_breakdown` 同一口径。
    pub field_confidence: Option<[f32; 7]>,
}

/// 七维 known 掩码 → 可读对象。
///
/// 键名与 `/api/match` 的 `score_breakdown.dimensions[].field` 逐字相同
/// （`routes/misc.rs` 的 `score_breakdown`），界面才能用同一套标签渲染两处
/// 的「为什么」。下标顺序对齐 `mt_core::score::ScoreBreakdown::known`；
/// 那份顺序是 mt-core 的公开契约，这里只是按同一顺序起名，不重新定义。
fn known_mask_json(known: [bool; 7]) -> serde_json::Value {
    serde_json::json!({
        "title": known[0],
        "artist": known[1],
        "album": known[2],
        "duration": known[3],
        "track": known[4],
        "trust": known[5],
        "year": known[6],
    })
}

/// 引擎的七维相似度 → 定长数组，顺序对齐 `ScoreBreakdown::known`。
///
/// 只做搬运，不重算：`/api/match` 的 `score_breakdown.dimensions[].score`
/// 与这里是同一份数字。
fn breakdown_values(b: &mt_core::score::ScoreBreakdown) -> [f32; 7] {
    [
        b.title, b.artist, b.album, b.duration, b.track, b.trust, b.year,
    ]
}

/// 七维逐字段置信度 → 可读对象，**未知维写 null**。
///
/// 引擎对未知维填的是中性占位 0.5（不参与归一化总分），照抄出去就是
/// 「缺值看起来像一半像」——用户据此会把中性分读成真实相似度。
/// 键名与 `known_mask_json` 逐字相同，也与 `/api/match` 的
/// `score_breakdown.dimensions[].field` 相同，界面才能用同一套标签渲染。
fn field_confidence_json(values: [f32; 7], known: [bool; 7]) -> serde_json::Value {
    let dim = |i: usize| {
        if known[i] {
            serde_json::json!(values[i])
        } else {
            serde_json::Value::Null
        }
    };
    serde_json::json!({
        "title": dim(0),
        "artist": dim(1),
        "album": dim(2),
        "duration": dim(3),
        "track": dim(4),
        "trust": dim(5),
        "year": dim(6),
    })
}

impl ProposeOutcome {
    pub(crate) fn to_payload(&self) -> serde_json::Value {
        serde_json::json!({
            "ok": self.ok,
            "score": self.score,
            "proposals": self.proposals,
            "evidence": self.evidence,
            "reason": self.reason,
            "fingerprint_miss": self.fingerprint_miss,
            "margin": self.margin,
            "ambiguous": self.ambiguous,
            "top_score": self.top_score,
            "second_score": self.second_score,
            "known": self.known.map(known_mask_json),
            // 与 known 成对：两者同时为 null 表示「这一轮没走到打分」。
            // 未知维不把引擎的 0.5 占位写出去（见 field_confidence_json）。
            "field_confidence": match self.field_confidence.zip(self.known) {
                Some((values, known)) => field_confidence_json(values, known),
                None => serde_json::Value::Null,
            },
        })
    }

    pub(crate) fn log_line(&self) -> String {
        format!(
            "ok={} props={} fingerprint_miss={}",
            self.ok,
            self.proposals.len(),
            self.fingerprint_miss
        )
    }
}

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

/// 把专辑级建议补到逐曲结果里：同字段已被曲目路径覆盖的不重复添加。
///
/// `takeover` 里的字段是例外（#812 `v2` 档的 `artist` / `album`）：专辑级对齐
/// 结论**接管**这些字段 —— 专辑级给了值就替换逐曲候选，没给就**保留**逐曲的
/// （不因为接管而把逐曲已经有的建议删掉）。
fn merge_album_extra(
    out: &mut ProposeOutcome,
    extra: Vec<musicbrainz::Proposal>,
    takeover: &[&str],
) {
    if extra.is_empty() {
        return;
    }
    for field in takeover {
        if extra.iter().any(|p| p.field == *field) {
            out.proposals.retain(|p| p.field != *field);
        }
    }
    let have: std::collections::HashSet<String> =
        out.proposals.iter().map(|p| p.field.clone()).collect();
    out.proposals
        .extend(extra.into_iter().filter(|p| !have.contains(&p.field)));
}

/// 单曲提案完成事件：单点路径与批量路径共用（R44-F125-1）。
///
/// 批量一次跑 30–60 秒，没有逐曲完成事件就只能看到「卡住了」，定位不到是哪首；
/// 两条路径必须发同一种事件、同一组字段，字段取值以当前 `out` 为准。
fn log_propose_complete(out: &ProposeOutcome, track_id: i64) {
    let sources: Vec<&str> = out.proposals.iter().map(|p| p.source.as_str()).collect();
    tracing::info!(target: "mt_server::propose", track_id, ok = out.ok,
        score = out.score, fields = out.proposals.len(), sources = ?sources,
        fingerprint_miss = out.fingerprint_miss,
        reason = out.reason.as_deref().unwrap_or(""), "propose: 完成");
}

/// 批量提案的**串行参考实现**（只给测试用）。
///
/// 生产路径走 `batch_propose_parallel`（受控并行）。这一份留下来不是为了跑，
/// 而是为了当**独立参照**：断言「并行结果 == 串行结果」时，它是那条参照线。
/// 两条路共用同一份合成逻辑（`batch_merge_items`），所以差异只可能来自并发本身。
#[cfg(test)]
pub(crate) fn batch_propose_with(
    conn: &rusqlite::Connection,
    ids: &[i64],
    min_score: f64,
    fetch: impl Fn(&rusqlite::Connection, &[i64]) -> Vec<AlbumSources>,
    propose: impl Fn(&rusqlite::Connection, i64, f64) -> Result<ProposeOutcome, String>,
) -> Vec<serde_json::Value> {
    // 1) 核心提议先行：保留输入顺序，失败项也要各自产出一条错误 payload。
    let cores: Vec<(i64, Result<ProposeOutcome, String>)> = ids
        .iter()
        .map(|id| (*id, propose(conn, *id, min_score)))
        .collect();

    // 2) 只为成功项抓源，沿用按 (album, artist) 分组、每组一次查询的优化。
    let ok_ids: Vec<i64> = cores
        .iter()
        .filter(|(_, r)| r.is_ok())
        .map(|(id, _)| *id)
        .collect();
    let fetched = if ok_ids.is_empty() {
        Vec::new()
    } else {
        fetch(conn, &ok_ids)
    };
    batch_merge_items(conn, cores, Ok(fetched))
}

/// 批量提案的**受控并行**版本（#105）。
///
/// 与串行的 `batch_propose_with` 共用同一份合成逻辑（`batch_merge_items`），
/// 所以「并行结果 == 串行结果」是构造上保证的，不是靠两边各写一遍碰运气。
///
/// 三条不变式：
///
/// 1. **并发有上限**：`concurrency` 是硬上限（`map_bounded` 保证）。
/// 2. **失败被隔离**：某一路的核心提议失败只影响它自己，其余照常产出。
/// 3. **结果按输入顺序**：第 n 项对应第 n 个 id。
///
/// 速率预算不变：MB 的 1 rps（进程级共享限流器）与 AcoustID 的 3 次/秒
/// （进程级令牌桶）本来就是**全局**的，并发只让两个限流域重叠，
/// 不会把任何一方的请求速率放大。
pub(crate) fn batch_propose_parallel_with(
    ids: &[i64],
    min_score: f64,
    concurrency: usize,
    open_conn: impl Fn() -> Result<rusqlite::Connection, String> + Sync,
    fetch: impl Fn(&rusqlite::Connection, &[i64]) -> Vec<AlbumSources> + Sync,
    propose: impl Fn(&rusqlite::Connection, i64, f64) -> Result<ProposeOutcome, String> + Sync,
) -> Vec<serde_json::Value> {
    // 1) 核心提议并发跑；每路一个自己的连接（SQLite 连接不跨线程共享）。
    let cores: Vec<(i64, Result<ProposeOutcome, String>)> =
        crate::parallel::map_bounded(ids, concurrency, &open_conn, |conn, id| {
            propose(conn, id, min_score)
        })
        .into_iter()
        .zip(ids.iter())
        .map(|(r, id)| (*id, r))
        .collect();

    // 2) 合成阶段需要一条连接读本地标签（track_ctx）与抓专辑级源。
    //    开不出连接就如实把整批标成失败——静默丢掉专辑级建议会让界面
    //    显示「刮到了」却少了年份/碟号。
    let Ok(conn) = open_conn() else {
        let reason = "打开数据库失败".to_string();
        return ids
            .iter()
            .map(|id| batch_error_payload(*id, &reason))
            .collect();
    };
    let ok_ids: Vec<i64> = cores
        .iter()
        .filter(|(_, r)| r.is_ok())
        .map(|(id, _)| *id)
        .collect();
    let fetched = if ok_ids.is_empty() {
        Ok(Vec::new())
    } else {
        Ok(fetch(&conn, &ok_ids))
    };
    batch_merge_items(&conn, cores, fetched)
}

/// 批量提案（受控并行，生产路径）：从 `db_path` 打开的库上跑。
pub(crate) fn batch_propose_parallel(
    db_path: &std::path::Path,
    ids: &[i64],
    min_score: f64,
    concurrency: usize,
) -> Vec<serde_json::Value> {
    batch_propose_parallel_with(
        ids,
        min_score,
        concurrency,
        || mt_db::open_migrated(db_path).map_err(|e| format!("打开数据库失败：{e}")),
        |conn, ok_ids| album_sources_by_group(conn, ok_ids, load_album_sources),
        |conn, id, min_score| {
            propose_one_core(conn, id, min_score, false).map_err(|e| e.to_string())
        },
    )
}

/// 批量刮削的并发上限：复用「刮削线程数」（`scrape.threads`，1–16，有硬上限）。
///
/// 与后台刮削 worker 用同一个键：两者问的都是「同时允许多少路刮削在跑」。
/// 第三方的速率预算（MB 1 rps、AcoustID 3 次/秒）本来就是进程级的，
/// 并发只让两个限流域重叠，不会放大任何一方的请求速率。
pub(crate) fn batch_concurrency() -> usize {
    config::scrape_threads().max(1) as usize
}

/// 失败项的 payload（串行/并行两条路共用，别各写一遍）。
fn batch_error_payload(id: i64, reason: &str) -> serde_json::Value {
    serde_json::json!({
        "track_id": id, "ok": false, "error": true, "score": null,
        "proposals": [], "reason": reason,
    })
}

/// 把「核心提议结果 + 专辑级源」合成最终 payload（串行与并行两条路共用同一份）。
///
/// `fetched` 为 `Err` 时（如抓源连接开不出来），成功项一律如实标成失败：
/// 静默丢掉专辑级建议会让界面显示「刮到了」却少了年份/碟号。
fn batch_merge_items(
    conn: &rusqlite::Connection,
    cores: Vec<(i64, Result<ProposeOutcome, String>)>,
    fetched: Result<Vec<AlbumSources>, String>,
) -> Vec<serde_json::Value> {
    let ok_count = cores.iter().filter(|(_, r)| r.is_ok()).count();
    // R51-5：seam 按位置消费 fetch 结果（第 n 项源配第 n 个成功项 id）。
    // 守卫把「等长同序」从隐含假设变成显式契约，防止将来实现换成重排/去重的 fetch 后静默错配。
    let (cores, mut sources) = match fetched {
        Ok(v) => {
            debug_assert_eq!(v.len(), ok_count, "fetch 必须返回与成功项等长同序的源结果");
            (cores, Some(v.into_iter()))
        }
        Err(e) => {
            let cores = cores
                .into_iter()
                .map(|(id, r)| match r {
                    Ok(_) => (id, Err(e.clone())),
                    Err(msg) => (id, Err(msg)),
                })
                .collect::<Vec<_>>();
            (cores, None)
        }
    };
    let mut items = Vec::with_capacity(cores.len());
    // #15 AC1 / #810：专辑级对齐是**新识别规则**，档位决定它的用途：
    // `legacy`（默认）不跑；`shadow` 只记录分歧（不改结论）；`v2` 成为结论（曲名/曲序）。
    // 三档的逐曲提案在 `legacy` 与 `shadow` 下完全一样，`v2` 才多出对齐结论。
    let mode = config::recognize_mode(conn);
    let shadow_on = mode == recognize_mode::SHADOW;
    let v2_on = mode == recognize_mode::V2;
    let alignment_on = shadow_on || v2_on;
    // #13 选项 1：影子专辑级对齐的输入，循环里顺手收集，循环后统一分组比对。
    let mut shadow_inputs: Vec<album_shadow::Entry> = Vec::new();
    // 对齐要按**整组**算，所以先把成功的逐曲结果攒着，等组内输入到齐再合成 payload。
    // `slot` 是它在 `items` 里的位置 —— 失败项各自占位，输出顺序仍与输入一致。
    struct Pending {
        slot: usize,
        id: i64,
        out: ProposeOutcome,
        ctx: TrackCtx,
        src: AlbumSources,
    }
    let mut pending: Vec<Pending> = Vec::new();
    for (id, core) in cores {
        match core {
            Ok(out) => {
                // 与单点路径同一时刻（专辑级合并之前）发完成事件，保证逐曲可观测；
                // 跨 PR 冲突消解：保留 #152 的逐曲完成日志，错误项不产生事件。
                log_propose_complete(&out, id);
                let ctx = track_ctx(conn, id);
                let src = sources
                    .as_mut()
                    .and_then(|it| it.next())
                    .unwrap_or_default();
                if alignment_on {
                    shadow_inputs.extend(album_shadow_entry(conn, id, &src));
                }
                let slot = items.len();
                items.push(serde_json::Value::Null);
                pending.push(Pending {
                    slot,
                    id,
                    out,
                    ctx,
                    src,
                });
            }
            Err(e) => items.push(batch_error_payload(id, &e)),
        }
    }
    // `v2` 档：对齐结果**成为结论**（#810）。`legacy`/`shadow` 不查这张表。
    let conclusions = if v2_on {
        album_shadow::align_conclusions(&shadow_inputs)
    } else {
        album_shadow::Conclusions::default()
    };
    for Pending {
        slot,
        id,
        mut out,
        ctx,
        src,
    } in pending
    {
        // 只有「这组真的比对过」才交给对齐口径；否则退回旧的逐曲口径
        // （平铺库 / 批次里只选中专辑的 1 首 —— v2 用户不该比 legacy 少拿建议）。
        let alignment = if conclusions.considered.contains(&id) {
            AlbumAlignment::On(conclusions.pairs.get(&id))
        } else {
            AlbumAlignment::Off
        };
        let extra = album_proposals_from_sources(&src, &ctx, alignment);
        // #812：`v2` 档且这首有对齐结论时，`artist` / `album` 由对齐结论接管 ——
        // 逐曲候选（含逐曲置信度闸）不再占这两个字段。
        let takeover: &[&str] = match alignment {
            AlbumAlignment::On(Some(_)) => &["artist", "album"],
            AlbumAlignment::On(None) | AlbumAlignment::Off => &[],
        };
        merge_album_extra(&mut out, extra, takeover);
        let mut v = out.to_payload();
        v["track_id"] = serde_json::json!(id);
        items[slot] = v;
    }
    if shadow_on {
        annotate_album_shadow(&mut items, shadow_inputs);
    }
    items
}

/// 影子专辑级对齐的一首输入（#13 选项 1）：本地标签 + 组内一次抓到的源曲目表。
///
/// 源曲目表只从 Discogs 详情拿（`DiscogsInfo::track_titles`）：MusicBrainz 的发行查询
/// 这条链路只给专辑级事实（`albumsource::ReleaseInfo` 没有曲目表）。拿不到就返回
/// `None` —— 这组不参与影子比对，逐曲路径完全不变（这是「本次没有可比对的曲目表」，
/// 不是错误）。
///
/// 专辑艺术家取 `album_artist`，空则退回 `artist`（与刮削 worker 的
/// `COALESCE(NULLIF(tg.album_artist,''), tg.artist, '')` 同一口径）。
fn album_shadow_entry(
    conn: &rusqlite::Connection,
    track_id: i64,
    src: &AlbumSources,
) -> Option<album_shadow::Entry> {
    let dg = src.dg.as_ref()?;
    // #812：源曲目表每一行带上**同一次**源查询给出的发行字段（不另起一次查询）。
    // 逐曲艺术家尚未接入 ⇒ 同一张专辑的每一行目前是同一份值；结构不变，
    // 逐曲艺术家接入后这里改成逐行取值即可。
    let source_tracks: Vec<album_shadow::SourceTrack> = dg
        .track_titles
        .iter()
        .enumerate()
        .map(|(i, title)| {
            let (disc_no, track_no) = dg
                .track_positions
                .get(i)
                .and_then(|p| p.as_deref())
                .map(discogssource::split_position)
                .unwrap_or((None, None));
            album_shadow::SourceTrack {
                title: title.clone(),
                artist: dg.artist.clone(),
                album: Some(dg.album.clone()),
                track_no: track_no.or_else(|| u32::try_from(i + 1).ok()),
                disc_no,
            }
        })
        .collect();
    let (album, album_artist): (String, String) = conn
        .query_row(
            "SELECT COALESCE(album, ''), COALESCE(NULLIF(album_artist, ''), artist, '')
             FROM tag WHERE track_id = ?1",
            params![track_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap_or_default();
    if album.trim().is_empty() {
        return None;
    }
    let meta = matcher::local_meta(conn, track_id);
    Some(album_shadow::Entry {
        track_id,
        album,
        album_artist,
        local: album_shadow::LocalTrack { track_id, meta },
        source_tracks,
    })
}

/// 把影子报告贴到组内每首的 payload 上（`album_shadow` 键），并记一条日志。
///
/// **只加字段、不改提案**：`proposals` / `ok` / `score` / `reason` 一律不动，
/// 所以逐曲路径的采纳与写盘结论不变；`album_shadow` 缺席 = 这曲不在
/// 「有专辑结构」的组里，或这次没拿到源曲目表。日志是这一轮的「本地记录」，
/// 不进库、不写盘（#621 裁决：先影子、不写）。
fn annotate_album_shadow(items: &mut [serde_json::Value], entries: Vec<album_shadow::Entry>) {
    if entries.is_empty() {
        return;
    }
    let groups = album_shadow::compare_groups(&entries);
    if groups.is_empty() {
        return;
    }
    let index_of: std::collections::HashMap<i64, usize> = items
        .iter()
        .enumerate()
        .filter_map(|(i, v)| v.get("track_id").and_then(|t| t.as_i64()).map(|t| (t, i)))
        .collect();
    for group in groups {
        tracing::info!(
            target: "mt_server::album_shadow",
            album = %group.report.album,
            album_artist = %group.report.album_artist,
            tracks = group.report.tracks,
            paired = group.report.paired,
            moved = group.report.moved,
            unmatched = group.report.unmatched,
            changed = group.report.changed,
            "album_shadow: 影子专辑级对齐分歧（只记录，不改提案）"
        );
        let Ok(value) = serde_json::to_value(&group.report) else {
            continue;
        };
        for id in &group.track_ids {
            if let Some(i) = index_of.get(id) {
                items[*i]["album_shadow"] = value.clone();
            }
        }
    }
}

pub(crate) fn propose_one(
    conn: &rusqlite::Connection,
    track_id: i64,
    min_score: f64,
    force: bool,
) -> Result<ProposeOutcome, String> {
    propose_one_typed(conn, track_id, min_score, force).map_err(|e| e.to_string())
}

/// 与 `propose_one` 同一条业务路径，但保留 AcoustID 配额的类型化判别，
/// 供后台 worker 决定「次日恢复」而不是 1 分钟退避。
pub(crate) fn propose_one_typed(
    conn: &rusqlite::Connection,
    track_id: i64,
    min_score: f64,
    force: bool,
) -> Result<ProposeOutcome, acoustid::LookupError> {
    let mut out = propose_one_core(conn, track_id, min_score, force)?;
    log_propose_complete(&out, track_id);
    // 专辑级字段（album/year/artist）与曲目无关：一次发行查询服务整张专辑，
    // 结果缓存 30 天。这里只补充曲目级路径没能给出的字段。
    merge_album_extra(&mut out, album_level_proposals(conn, track_id), &[]);
    Ok(out)
}

/// AcoustID 错误三类：确实没匹配 / 本地配置或前置条件不足 / 真正的源故障。
/// 只有第三类要向上抛给 worker（配额次日恢复、源故障重排）；前两类继续文本召回。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AcoustidErrorKind {
    NoMatch,
    Unavailable,
    Fault,
}

fn acoustid_error_kind(e: &acoustid::LookupError) -> AcoustidErrorKind {
    // 配额耗尽始终是故障；不再从人可读文案推断，避免改文案就改变退避策略。
    if e.is_quota_exceeded() {
        return AcoustidErrorKind::Fault;
    }
    let msg = e.message();
    if msg.contains("没有匹配结果") || msg.contains("空结果") {
        AcoustidErrorKind::NoMatch
    } else if msg.contains("未启用")
        || msg.contains("API key")
        || msg.contains("Chromaprint")
        || msg.contains("所需格式")
    {
        AcoustidErrorKind::Unavailable
    } else {
        AcoustidErrorKind::Fault
    }
}

/// `api_scrape_propose` 的错误到状态码映射：请求过多只看类型位，其余文案映射不变。
fn propose_error_status(e: &acoustid::LookupError) -> (StatusCode, &'static str) {
    let too_many_requests = e.is_too_many_requests();
    let e = e.to_string();
    if e.contains("没有匹配结果") {
        (StatusCode::NOT_FOUND, "acoustid_no_match")
    } else if e.contains("缺少 AcoustID") {
        (StatusCode::CONFLICT, "fingerprint_not_ready")
    } else if e.contains("未启用") || e.contains("API key") {
        (StatusCode::PRECONDITION_FAILED, "acoustid_not_configured")
    } else if too_many_requests {
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited")
    } else {
        (StatusCode::BAD_GATEWAY, "upstream_error")
    }
}

/// `api_acoustid_lookup` 的错误到状态码映射：请求过多只看类型位，其余文案映射不变。
fn lookup_error_status(e: &acoustid::LookupError) -> StatusCode {
    let too_many_requests = e.is_too_many_requests();
    let e = e.to_string();
    if e.contains("未启用") || e.contains("API key") {
        StatusCode::PRECONDITION_FAILED
    } else if too_many_requests {
        StatusCode::TOO_MANY_REQUESTS
    } else if e.contains("没有 Chromaprint") {
        StatusCode::CONFLICT
    } else if e.contains("没有匹配结果") {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::BAD_GATEWAY
    }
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
    /// 等待超出预算，收工（任务置 failed 并写明原因；请稍后重新运行本任务）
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
/// 返回 `None` 表示等待期间任务被取消（调用方应停止本批）；暂停时 tick 会原地阻塞、不返回。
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
    disc_no: Option<i32>,
    label: Option<String>,
    catalog_no: Option<String>,
    track_total: Option<i32>,
    genre: Option<String>,
    composer: Option<String>,
}

/// 多源合并（#98）：按字段收集所有来源的候选。
///
/// 顶层仍保留第一组的候选值，旧消费方不改也能读；同字段的其它来源值收进
/// `alternatives`（来源 / 值），不再静默丢弃。同值多源也记一条同值候选作为
/// 一致证据（顶层仍只有一份），不再把「大家同意」这个信息丢掉。
/// 谁优先、是否进 Review 由后续子任务裁决，这里只负责完整保留证据。
pub(crate) fn merge_by_field(
    first: Vec<musicbrainz::Proposal>,
    second: Vec<musicbrainz::Proposal>,
) -> Vec<musicbrainz::Proposal> {
    let mut out = first;
    for p in second {
        match out.iter_mut().find(|existing| existing.field == p.field) {
            Some(existing) => {
                if !existing
                    .alternatives
                    .iter()
                    .any(|a| a.source == p.source && a.to.as_deref() == Some(p.to.as_str()))
                {
                    // #208：专辑级 alternatives 不带来源置信度（score: None），与逐曲级
                    // collect_multi_source_evidence 的 Some(hit.score) 刻意不对称；#99 决策前
                    // 不得与基于 score 的裁决混用，也不要在此处透传分数。
                    existing.alternatives.push(mt_core::FieldCandidate {
                        field: p.field.clone(),
                        source: p.source.clone(),
                        to: Some(p.to.clone()),
                        score: None,
                        alternatives: Vec::new(),
                    });
                }
            }
            None => out.push(p),
        }
    }
    out
}

/// 多源证据收集（#98 / #116）：顶层可写 proposals 只保留选中源的候选，
/// 非选中命中的候选一律作为 alternatives / evidence 保留，绝不提升到写盘集合。
/// 返回的 evidence 只进 payload 供冲突判定消费，写盘口不读它。
pub(crate) fn collect_multi_source_evidence(
    selected: &textsource::UnifiedHit,
    all_hits: &[textsource::UnifiedHit],
) -> (Vec<musicbrainz::Proposal>, Vec<mt_core::FieldCandidate>) {
    let mut top = selected.proposals.clone();
    let mut evidence: Vec<mt_core::FieldCandidate> = Vec::new();
    let candidate = |p: &musicbrainz::Proposal, score: f32| mt_core::FieldCandidate {
        field: p.field.clone(),
        source: p.source.clone(),
        to: Some(p.to.clone()),
        score: Some(score as f64),
        alternatives: Vec::new(),
    };
    for hit in all_hits {
        if hit.source == selected.source {
            continue;
        }
        for p in &hit.proposals {
            match top.iter_mut().find(|existing| existing.field == p.field) {
                // 选中源已有该字段：同值 = 一致证据，异值 = 冲突候选，都只进 alternatives。
                Some(existing) => {
                    let c = candidate(p, hit.score);
                    if !existing
                        .alternatives
                        .iter()
                        .any(|a| a.source == c.source && a.to == c.to)
                    {
                        existing.alternatives.push(c);
                    }
                }
                // 选中源对该字段无提案（认可本地值 / 无数据）：只记非写盘证据，
                // 绝不 push 到顶层——顶层就是 ConfirmedPatch 的写盘口（#116）。
                None => {
                    let c = candidate(p, hit.score);
                    if !evidence
                        .iter()
                        .any(|a| a.field == c.field && a.source == c.source && a.to == c.to)
                    {
                        evidence.push(c);
                    }
                }
            }
        }
    }
    (top, evidence)
}

/// 一次专辑级查询的结果，可复用给同组所有曲目（issue #104）。
/// 只存源给出的专辑级事实；曲序等逐曲字段仍按每首自己的标签重算，保证与逐曲路径一致。
#[derive(Default, Clone)]
pub(crate) struct AlbumSources {
    pub(crate) mb: Option<albumsource::ReleaseInfo>,
    pub(crate) dg: Option<discogssource::DiscogsInfo>,
}

/// 专辑级查询 seam：每组只调一次（MB + Discogs 各一次），生产走真网络，测试注入计数器。
fn load_album_sources(
    conn: &rusqlite::Connection,
    album: &str,
    artist: Option<&str>,
) -> AlbumSources {
    // MB 只提供第一意见：无结果/失败时 Discogs 仍可独立兜底（#41）
    let mb = match albumsource::lookup(conn, album, artist) {
        Ok(v) => v,
        Err(e) => {
            tracing::debug!(album, error = %e, "MB 专辑级查询无结果（转 Discogs 兜底）");
            None
        }
    };
    let dg = match discogssource::lookup(conn, album, artist) {
        Ok(v) => v,
        Err(e) => {
            tracing::debug!(album, error = %e, "Discogs 查询失败（忽略）");
            None
        }
    };
    AlbumSources { mb, dg }
}

/// 按 (album, artist) 归一化分组，每组只取一次源结果；返回值必须与输入 id **等长同序**
/// （长度相等，且第 n 项严格对应第 n 个 id），批量 seam 按位置消费此返回值。
/// 没有专辑名的曲目各自成组，不改变其逐曲路径。
pub(crate) fn album_sources_by_group(
    conn: &rusqlite::Connection,
    ids: &[i64],
    fetch: impl Fn(&rusqlite::Connection, &str, Option<&str>) -> AlbumSources,
) -> Vec<AlbumSources> {
    let mut groups: Vec<(String, Vec<i64>)> = Vec::new();
    let mut slots: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for id in ids {
        let (album, artist): (Option<String>, Option<String>) = conn
            .query_row(
                "SELECT album, artist FROM tag WHERE track_id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap_or_default();
        let key = match album.as_deref().filter(|a| !a.trim().is_empty()) {
            Some(a) => format!(
                "{}|{}",
                mt_core::search::normalized(a),
                artist
                    .as_deref()
                    .map(mt_core::search::normalized)
                    .unwrap_or_default()
            ),
            None => format!("\u{1}track:{id}"),
        };
        let slot = match slots.get(&key) {
            Some(i) => *i,
            None => {
                let i = groups.len();
                groups.push((key.clone(), Vec::new()));
                slots.insert(key, i);
                i
            }
        };
        groups[slot].1.push(*id);
    }

    let mut by_id: std::collections::HashMap<i64, AlbumSources> =
        std::collections::HashMap::with_capacity(ids.len());
    for (_, track_ids) in groups {
        let ctx = track_ctx(conn, track_ids[0]);
        let sources = match ctx.album.as_deref().filter(|a| !a.trim().is_empty()) {
            Some(a) => fetch(conn, a, ctx.artist.as_deref()),
            None => AlbumSources::default(),
        };
        for id in track_ids {
            // 同一组共享同一份源结果：只在组内克隆（≤10 首），不再每首发查询
            by_id.insert(
                id,
                AlbumSources {
                    mb: sources.mb.clone(),
                    dg: sources.dg.clone(),
                },
            );
        }
    }
    // 非破坏性读取：同一 id 在输入里出现多次时，每次都要拿到同一份组结果；
    // remove 会让第二个槽位读到 default（空源），批量结果因此不一致。
    ids.iter()
        .map(|id| by_id.get(id).cloned().unwrap_or_default())
        .collect()
}

/// 专辑级对齐在「专辑级建议」里的用法（#810）。
///
/// 三个状态必须分开，否则会把「不是 v2 档」和「v2 档但这首没配上」混成同一个 `None`：
///
/// | 状态 | 含义 | 曲名 / 曲序 |
/// |---|---|---|
/// | `Off` | 非 `v2` 档，或 `v2` 档但这首所在组**没有可比对的专辑结构**（平铺库 / 批次只选中 1 首） | 走旧的逐曲口径（标题唯一命中反推曲序） |
/// | `On(None)` | `v2` 档，组可比，但这首**没配上**（缺轨 / 多文件） | **不产生**结论，也不退回旧口径 |
/// | `On(Some(a))` | `v2` 档，且有对齐结论 | 曲名 / 曲序取对齐位置 |
///
/// 中间那一档是验证回合抓到的真 bug：退回旧口径会让「没配上的第 3 首」按标题命中
/// 反推出与第 1 首相同的序号（用户确认后写盘就是重复序号）。而「组根本没比对过」
/// 必须留在 `Off`：那时对齐什么也不知道，退回旧口径才是对的。
#[derive(Debug, Clone, Copy)]
enum AlbumAlignment<'a> {
    Off,
    On(Option<&'a album_shadow::Alignment>),
}

/// 专辑级建议：album（仅缺失时）/ artist / year + Discogs 扩展字段 + 曲序。
/// 源结果来自 `AlbumSources`（同组共享），逐曲标签来自 `TrackCtx`（每首独立）。
///
/// `alignment` 只在 `v2` 档是 `On`（#810）：那时曲名 / 曲序取专辑级对齐给出的结论；
/// `Off` 时与 `legacy`/`shadow` 完全一样（曲序靠「标题在源曲目表里唯一命中」反推）。
///
/// #812：`v2` 档的对齐结论还接管 `artist` / `album`（专辑级事实优先于逐曲候选），
/// 所以它排在多源合并的**第一位**：同字段的其它来源值进 `alternatives`（证据），
/// 顶层取对齐结论。`legacy` / `shadow` 档 `align_props` 为空，形状与行为不变。
fn album_proposals_from_sources(
    sources: &AlbumSources,
    ctx: &TrackCtx,
    alignment: AlbumAlignment<'_>,
) -> Vec<musicbrainz::Proposal> {
    let TrackCtx {
        album,
        artist,
        year,
        title,
        track_no,
        disc_no,
        label,
        catalog_no,
        track_total,
        genre,
        composer,
    } = ctx;
    let Some(album) = album.as_deref().filter(|a| !a.trim().is_empty()) else {
        return Vec::new();
    };
    let align_props = match alignment {
        AlbumAlignment::On(Some(a)) => alignment_proposals(
            a,
            title.as_deref(),
            *track_no,
            *disc_no,
            artist.as_deref(),
            Some(album),
        ),
        // `v2` 档但这首没配上：不知道该对到哪一首，**不猜**（也不退回标题口径）。
        AlbumAlignment::On(None) | AlbumAlignment::Off => Vec::new(),
    };
    let mb_props = match &sources.mb {
        Some(info) => albumsource::proposals(info, Some(album), artist.as_deref(), *year),
        None => Vec::new(),
    };
    let dg_props = match &sources.dg {
        Some(di) => {
            let mut props = discogssource::proposals(di, Some(album), artist.as_deref(), *year);
            props.extend(discogssource::extra_field_proposals(
                di,
                label.as_deref(),
                catalog_no.as_deref(),
                *track_total,
            ));
            // 流派只在本地为空时补：Discogs 的 genre/styles 粒度粗，覆盖用户已填的
            // 风格是在毁信息（与「专辑名可用时不改」同一取向，issue #1029）。
            let genre_empty = genre
                .as_deref()
                .map(str::trim)
                .map(str::is_empty)
                .unwrap_or(true);
            if genre_empty
                && let Some(g) = di.genres.iter().map(|g| g.trim()).find(|g| !g.is_empty())
            {
                props.push(musicbrainz::Proposal {
                    script_only: false,
                    field: "genre".to_string(),
                    from: None,
                    to: g.to_string(),
                    source: "discogs".to_string(),
                    alternatives: Vec::new(),
                });
            }
            match alignment {
                // 对齐建议已单独前置在 `align_props`。
                AlbumAlignment::On(Some(_)) | AlbumAlignment::On(None) => {}
                AlbumAlignment::Off => {
                    if let Some(p) =
                        discogssource::track_no_proposal(di, title.as_deref(), *track_no)
                    {
                        props.push(p);
                    }
                    if let Some(p) = discogssource::disc_no_proposal(di, title.as_deref(), *disc_no)
                    {
                        props.push(p);
                    }
                    if let Some(p) =
                        discogssource::composer_proposal(di, title.as_deref(), composer.as_deref())
                    {
                        props.push(p);
                    }
                }
            }
            props
        }
        None => Vec::new(),
    };
    merge_by_field(align_props, merge_by_field(mb_props, dg_props))
}

/// `v2` 档（#810 / #812）：把专辑级对齐的结论翻译成曲名 / 曲序 / 艺术家 / 专辑名建议。
///
/// 与逐曲路径的差别不只是「算得更准」，而是**有的库它才给得出**：逐曲路径要求
/// 「本地曲名在源曲目表里唯一命中」才敢给曲序，本地曲名是占位符（`Track01`）或带
/// 后缀时直接给不出；专辑级对齐按整组唯一分配、曲名只是其中一个维度，所以这类库
/// 也能给出结论。
///
/// #812：艺术家 / 专辑名取**对齐到的那一行**的源字段（与曲名同一行，不另起查询）。
/// 「值没变就不给」与曲名同一口径（归一后比较）。两处安全阀沿用既有规矩：
/// 艺术家不给「信息变少」的建议（`周杰伦 袁咏琳` → `周杰伦`），
/// 专辑名在本地可用时以本地为准（现场/合辑/自建整理目录的目录名就是权威）。
fn alignment_proposals(
    aligned: &album_shadow::Alignment,
    current_title: Option<&str>,
    current_track_no: Option<i32>,
    current_disc_no: Option<i32>,
    current_artist: Option<&str>,
    current_album: Option<&str>,
) -> Vec<musicbrainz::Proposal> {
    let mut out = Vec::new();
    let want_title = aligned.source_title.trim();
    let title_differs = !want_title.is_empty()
        && current_title
            .map(|t| mt_core::search::normalized(t) != mt_core::search::normalized(want_title))
            .unwrap_or(true);
    if title_differs {
        out.push(musicbrainz::Proposal {
            script_only: false,
            field: "title".to_string(),
            from: current_title.map(|t| t.to_string()),
            to: want_title.to_string(),
            source: "discogs".to_string(),
            alternatives: Vec::new(),
        });
    }
    if i32::try_from(aligned.source_track_no).ok() != current_track_no {
        out.push(musicbrainz::Proposal {
            script_only: false,
            field: "track_no".to_string(),
            from: current_track_no.map(|n| n.to_string()),
            to: aligned.source_track_no.to_string(),
            source: "discogs".to_string(),
            alternatives: Vec::new(),
        });
    }
    if let Some(want) = aligned.source_disc_no
        && i32::try_from(want).ok() != current_disc_no
    {
        out.push(musicbrainz::Proposal {
            script_only: false,
            field: "disc_no".to_string(),
            from: current_disc_no.map(|n| n.to_string()),
            to: want.to_string(),
            source: "discogs".to_string(),
            alternatives: Vec::new(),
        });
    }
    // #812：艺术家（对齐到的那一行的源字段）。
    if let Some(want) = aligned
        .source_artist
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let differs = current_artist
            .map(|c| mt_core::search::normalized(c) != mt_core::search::normalized(want))
            .unwrap_or(true);
        // 「信息变少」不作为建议：`周杰伦 袁咏琳` → `周杰伦` 会抹掉合作者。
        let loses_info = current_artist
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .is_some_and(|c| {
                crate::qqsource::same_artist(c, want) && crate::qqsource::loses_artist_info(c, want)
            });
        if differs && !loses_info {
            out.push(musicbrainz::Proposal {
                script_only: false,
                field: "artist".to_string(),
                from: current_artist.map(|a| a.to_string()),
                to: want.to_string(),
                source: "discogs".to_string(),
                alternatives: Vec::new(),
            });
        }
    }
    // #812：专辑名（对齐到的那一行的源字段）。
    if let Some(want) = aligned
        .source_album
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && current_album
            .map(|c| mt_core::search::normalized(c) != mt_core::search::normalized(want))
            .unwrap_or(true)
        // 本地专辑名可用时以它为准：现场/合辑/自建整理目录的专辑名就是权威，
        // 源的录音室专辑盖上去会打乱分组（实测 18 条专辑建议全错）。
        && crate::qqsource::album_needs_source(current_album)
    {
        out.push(musicbrainz::Proposal {
            script_only: false,
            field: "album".to_string(),
            from: current_album.map(|a| a.to_string()),
            to: want.to_string(),
            source: "discogs".to_string(),
            alternatives: Vec::new(),
        });
    }
    out
}

/// 从 tag 读取每首曲目的专辑上下文（8 字段用结构体避免 clippy 类型过复杂）。
fn track_ctx(conn: &rusqlite::Connection, track_id: i64) -> TrackCtx {
    let full = conn.query_row(
        "SELECT album, artist, year, title, track_no, disc_no, label, catalog_no, track_total, genre, composer FROM tag WHERE track_id = ?1",
        params![track_id],
        |r| {
            Ok(TrackCtx {
                album: r.get(0)?,
                artist: r.get(1)?,
                year: r.get(2)?,
                title: r.get(3)?,
                track_no: r.get(4)?,
                disc_no: r.get(5)?,
                label: r.get(6)?,
                catalog_no: r.get(7)?,
                track_total: r.get(8)?,
                genre: r.get(9)?,
                composer: r.get(10)?,
            })
        },
    );
    if let Ok(ctx) = full {
        return ctx;
    }
    // 旧库 / 测试 schema 可能还没有 genre 列：退回旧列集，别的字段不能因此丢。
    conn.query_row(
        "SELECT album, artist, year, title, track_no, disc_no, label, catalog_no, track_total FROM tag WHERE track_id = ?1",
        params![track_id],
        |r| {
            Ok(TrackCtx {
                album: r.get(0)?,
                artist: r.get(1)?,
                year: r.get(2)?,
                title: r.get(3)?,
                track_no: r.get(4)?,
                disc_no: r.get(5)?,
                label: r.get(6)?,
                catalog_no: r.get(7)?,
                track_total: r.get(8)?,
                genre: None,
                composer: None,
            })
        },
    )
    .unwrap_or_default()
}

fn album_level_proposals(conn: &rusqlite::Connection, track_id: i64) -> Vec<musicbrainz::Proposal> {
    let ctx = track_ctx(conn, track_id);
    let sources = match ctx.album.as_deref().filter(|a| !a.trim().is_empty()) {
        Some(a) => load_album_sources(conn, a, ctx.artist.as_deref()),
        None => AlbumSources::default(),
    };
    album_proposals_from_sources(&sources, &ctx, AlbumAlignment::Off)
}

/// 把各源 `Fallback` 归一成候选列表。
///
/// 失败、限流、无结果、关闭都只是「这个源没给东西」，不能把整首记 failed。
fn collect_fallback_hits(
    results: Vec<textsource::Fallback>,
    fingerprint_miss: bool,
) -> Vec<textsource::UnifiedHit> {
    results
        .into_iter()
        .filter_map(|result| match result {
            textsource::Fallback::Hit(hit) => Some(hit),
            textsource::Fallback::Failed(e) => {
                tracing::debug!(error = %e, "数据源失败，跳过该源但曲目不记 failed");
                None
            }
            textsource::Fallback::NoHit
            | textsource::Fallback::NoTitle
            | textsource::Fallback::Disabled => None,
        })
        .map(|mut hit| {
            hit.fingerprint_miss |= fingerprint_miss;
            hit
        })
        .collect()
}

/// AcoustID 没命中/不可用时的文本召回：MB 文本 → QQ → 网易云 → 本地 NFO。
fn text_recall(
    conn: &rusqlite::Connection,
    track_id: i64,
    fingerprint_miss: bool,
) -> Vec<textsource::UnifiedHit> {
    collect_fallback_hits(
        vec![
            textsource::maybe_fallback(conn, track_id),
            crate::qqsource::maybe(conn, track_id),
            crate::qqsource::maybe_netease(conn, track_id),
            crate::nfosource::maybe(conn, track_id),
        ],
        fingerprint_miss,
    )
}

struct SelectedHit {
    hit: textsource::UnifiedHit,
    score: f32,
    margin: f32,
    ambiguous: bool,
    second_score: Option<f32>,
    /// `recognize` 的总分 + margin 判定通过；不代表可以自动写盘。
    accepted: bool,
    /// 选中候选的逐维 known 掩码，直接取自引擎的 `ScoreBreakdown`（#655）。
    /// 不在这里重算「有没有可比信息」——那会让界面解释与打分用两套判据。
    known: [bool; 7],
    /// 选中候选的逐维相似度（0–1），与 `known` 同序同键（#7 AC1）。
    ///
    /// 未知维这里是引擎的中性占位 0.5，**不能直接当置信度用**：
    /// `field_confidence_json` 按 `known` 把未知维写成 null。
    field_confidence: [f32; 7],
}

/// 用统一识别 seam 给多源候选排序。
///
/// 分数、采纳与分差全部由 `mt_core::recognize` 给出；这里不另写阈值。
/// 所有候选都参与排序（包括与现有标签一致的本地 sidecar），
/// 否则「在线源说的不一样」会因为没有提案就绕过最高可信的本地证据。
fn select_unified_hit(
    local: &TrackMeta,
    hits: &[textsource::UnifiedHit],
    min_score: f64,
) -> Option<SelectedHit> {
    if hits.is_empty() {
        return None;
    }
    let metas: Vec<TrackMeta> = hits.iter().map(|h| h.meta.clone()).collect();
    let rec = recognize(
        local,
        &metas,
        &Weights::default(),
        min_score,
        mt_core::MIN_MARGIN,
    );
    let top = rec.ranked.first()?;
    let mut hit = hits.get(top.index)?.clone();
    hit.score = top.score;
    hit.reason = format!(
        "{}（综合 {:.2}，分差 {:.2}{}）",
        hit.reason,
        top.score,
        rec.margin,
        if rec.ambiguous { "，不确定" } else { "" }
    );
    Some(SelectedHit {
        hit,
        score: top.score,
        margin: rec.margin as f32,
        ambiguous: rec.ambiguous,
        second_score: rec.ranked.get(1).map(|s| s.score),
        accepted: rec.best.is_some() && !rec.ambiguous,
        known: top.breakdown.known,
        field_confidence: breakdown_values(&top.breakdown),
    })
}

/// AcoustID 命中 → 统一候选。
fn acoustid_hit(
    _conn: &rusqlite::Connection,
    local: &TrackMeta,
    hit: acoustid::LookupResult,
) -> Option<textsource::UnifiedHit> {
    let recording_id = hit.recording_id.clone().unwrap_or_default();
    let mb = musicbrainz::MbRecording {
        recording_id: recording_id.clone(),
        title: hit.title.clone(),
        artist: hit.artist.clone(),
        album: hit.album.clone(),
        year: hit.year,
    };
    let props = musicbrainz::proposals(
        &mb,
        local.title.as_deref(),
        local.artist.as_deref(),
        local.album.as_deref(),
        local.year,
    );
    Some(textsource::UnifiedHit {
        source: "acoustid".into(),
        score: hit.score as f32,
        proposals: props,
        reason: format!("AcoustID 指纹命中 {:.0}%", hit.score * 100.0),
        meta: TrackMeta {
            title: hit.title,
            artist: hit.artist,
            album: hit.album,
            // AcoustID 不给时长/曲序：留未知，不能把本地值抄过去冒充候选证据。
            duration_sec: 0,
            track_no: None,
            year: hit.year,
            source_trust: 1.0,
            album_artist: None,
            disc_no: None,
        },
        fingerprint_miss: false,
    })
}

/// 本地侧车来源：`.mt.json` / `album.nfo`（用户维护的直接证据，不是匹配猜测）。
fn is_local_sidecar(source: &str) -> bool {
    matches!(source, "mt.json" | "nfo")
}

fn outcome_from_hits(
    local: &TrackMeta,
    hits: Vec<textsource::UnifiedHit>,
    base_reason: Option<String>,
    fingerprint_miss: bool,
) -> ProposeOutcome {
    let Some(sel) = select_unified_hit(local, &hits, mt_core::MIN_SCORE) else {
        return ProposeOutcome {
            ok: true,
            score: None,
            proposals: Vec::new(),
            evidence: Vec::new(),
            reason: base_reason.or_else(|| Some("没有可用候选".into())),
            fingerprint_miss,
            margin: None,
            ambiguous: None,
            top_score: None,
            second_score: None,
            known: None,
            field_confidence: None,
        };
    };
    let mut reason = match base_reason {
        Some(base) => format!("{base}；{}", sel.hit.reason),
        None => sel.hit.reason.clone(),
    };
    // 本地侧车（.mt.json / album.nfo）是用户维护的**直接证据**，不是匹配猜测：
    // 它与现标签不一致时，七维相似度天然很低——低分恰恰是「两边有差异」的证据。
    // 若和在线源共用「相似度 < 采纳线就丢弃」这一刀切口径，最高可信的本地来源
    // 就会永远进不了复核队列（#493 验收 1）。所以带真实字段差异的本地侧车直接进
    // 复核（ok=false → 不自动采纳）；纯简繁差异仍按 noop 处理，免得整库繁简刷屏。
    let sidecar_conflict =
        is_local_sidecar(&sel.hit.source) && sel.hit.proposals.iter().any(|p| !p.script_only);
    if sidecar_conflict && (sel.score as f64) < mt_core::MIN_SCORE {
        reason = format!(
            "{reason}；本地侧车与现标签不一致（综合 {:.2}，低于在线源采纳线 {:.2}）。\
             它由用户维护、是直接证据：按「进复核」处理，不自动写入",
            sel.score,
            mt_core::MIN_SCORE
        );
    }
    // 低于自动采纳下限：不作为建议落库，避免把弱猜测写进待确认队列。
    // 本地侧车冲突是上面单独开的口子：那是差异证据，不是弱猜测。
    if (sel.score as f64) < mt_core::MIN_SCORE && !sidecar_conflict {
        return ProposeOutcome {
            ok: false,
            score: Some(sel.score as f64),
            proposals: Vec::new(),
            evidence: Vec::new(),
            reason: Some(format!(
                "{reason}；综合分低于采纳下限（margin {:.2}）",
                sel.margin
            )),
            fingerprint_miss: sel.hit.fingerprint_miss,
            margin: Some(sel.margin as f64),
            ambiguous: Some(sel.ambiguous),
            top_score: Some(sel.score as f64),
            second_score: sel.second_score.map(f64::from),
            known: Some(sel.known),
            field_confidence: Some(sel.field_confidence),
        };
    }
    // ambiguous 时仍给建议，但 ok=false → 人工复核；信任度维度仍来自 recognizer。
    let ok =
        sel.accepted && !sel.ambiguous && sel.hit.source == "acoustid" && !sel.hit.fingerprint_miss;
    let (proposals, evidence) = collect_multi_source_evidence(&sel.hit, &hits);
    ProposeOutcome {
        ok,
        score: Some(sel.score as f64),
        proposals,
        evidence,
        reason: Some(reason),
        fingerprint_miss: sel.hit.fingerprint_miss,
        margin: Some(sel.margin as f64),
        ambiguous: Some(sel.ambiguous),
        top_score: Some(sel.score as f64),
        second_score: sel.second_score.map(f64::from),
        known: Some(sel.known),
        field_confidence: Some(sel.field_confidence),
    }
}

fn propose_one_core(
    conn: &rusqlite::Connection,
    track_id: i64,
    min_score: f64,
    force: bool,
) -> Result<ProposeOutcome, acoustid::LookupError> {
    let local = matcher::local_meta(conn, track_id);
    // force=true 绕过本地缓存（含「没匹配到」的否定缓存），供人工强制重查
    let lookup = acoustid::lookup(conn, track_id, force);

    match lookup {
        Ok(hit) if hit.score >= min_score => {
            // 指纹高分：直接用它自己的候选走统一打分，不再打文本源。
            let hits = acoustid_hit(conn, &local, hit).into_iter().collect();
            Ok(outcome_from_hits(&local, hits, None, false))
        }
        Ok(hit) => {
            // 指纹低分：连同文本召回一起交给统一识别 seam。
            let fp_score = hit.score;
            let mut hits = text_recall(conn, track_id, true);
            if let Some(h) = acoustid_hit(conn, &local, hit) {
                hits.push(h);
            }
            Ok(outcome_from_hits(
                &local,
                hits,
                Some(format!(
                    "AcoustID 置信度 {:.0}% 低于阈值 {:.0}%，已转文本召回",
                    fp_score * 100.0,
                    min_score * 100.0
                )),
                false,
            ))
        }
        Err(e) => {
            // 配额/限流/网络等真正故障必须保持 Err：worker 按类型位设次日
            // next_retry_at；文案只用于展示。吞成 noop 会让源恢复后永久跳过。
            // 配置缺失与没匹配不是故障，继续文本召回（指纹未算完的曲目本来就该走文本路径）。
            if acoustid_error_kind(&e) == AcoustidErrorKind::Fault {
                return Err(e);
            }
            let hits = text_recall(conn, track_id, true);
            let reason = format!("AcoustID 无匹配/暂不可用，已转文本召回：{e}");
            Ok(outcome_from_hits(&local, hits, Some(reason), true))
        }
    }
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
    // 受控并行（#105）：逐曲串行时整块要 10 × (AcoustID 1–4s + MB 1.1s) ≈ 30–50 秒，
    // 用户在批量刮削进度条前干等。并发度复用「刮削线程数」（1–16，有硬上限），
    // 与后台 worker 共用同一份速率预算：MB 是进程级 1 rps、AcoustID 是进程级
    // 3 次/秒令牌桶 —— 并发只让两个限流域重叠，不放大任何一方的请求速率。
    let concurrency = batch_concurrency();
    let out = tokio::task::spawn_blocking(move || {
        // issue #104：同专辑曲目共享一次发行查询；逐曲字段仍由每首自己的标签算出。
        // performance（R44-F125-3）：只为核心提议成功的曲目抓源——AcoustID Fault
        // 时核心直接 Err，原实现却已把整批 MB/Discogs 查询打完。
        batch_propose_parallel(&db_path, &ids, min_score, concurrency)
    })
    .await;
    match out {
        Ok(items) => Json(batch_response_body(items, MAX)).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 批量 `/api/scrape/batch` 的响应体。
///
/// 抽成函数而不是写在 handler 里：`album_shadow` 这个键「有汇总才加、没有就不加」
/// 是 `legacy` 档（默认）响应体形状**完全不变**的唯一证据，值得直接用例钉住。
///
/// 汇总来自 [`album_shadow::summarize_payloads`]：逐首 payload 上的报告是**按组**
/// 贴的同一份，不能相加（会把同一组算成曲目数那么多遍），汇总自己按组去重。
fn batch_response_body(items: Vec<serde_json::Value>, limit: usize) -> serde_json::Value {
    // 先算汇总再 move 掉 items：汇总只读 payload，不需要额外一遍请求。
    let summary =
        album_shadow::summarize_payloads(&items).and_then(|s| serde_json::to_value(&s).ok());
    let mut body = serde_json::json!({ "items": items, "limit": limit });
    if let Some(v) = summary {
        body["album_shadow"] = v;
    }
    body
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
        let conn = mt_db::open_migrated(&db_path)
            .map_err(|e| acoustid::LookupError::from(format!("打开数据库失败：{e}")))?;
        // 人工重查用的独立连接：也把界面里保存的代理配置带上
        config::apply_proxy(&conn);
        let out = propose_one_typed(&conn, track_id, min_score, force)?;
        // 人工重查的结果也要落库：否则界面上还是旧状态（noop/failed），
        // 用户"点了重查、什么都没变"，也无法在筛选里看到新结果。
        let payload = out.to_payload();
        let status = proposal_status(&payload);
        let payload_str = payload.to_string();
        let fp_miss = payload
            .get("fingerprint_miss")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let _ = conn.execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, retry_count, next_retry_at, fp_miss_retried, updated_at)
             VALUES (?1, ?2, ?3, ?4, 0, 0, 0, unixepoch())
             ON CONFLICT(track_id) DO UPDATE SET
               status = excluded.status, score = excluded.score,
               payload = excluded.payload,
               retry_count = CASE WHEN excluded.status = 'failed'
                                  THEN scrape_proposal.retry_count + 1 ELSE 0 END,
               next_retry_at = 0,
               fp_miss_retried = CASE WHEN excluded.status = 'noop' AND ?5
                                      THEN 1 ELSE 0 END,
               updated_at = unixepoch()",
            params![track_id, status, out.score, payload_str, fp_miss],
        );
        Ok::<_, acoustid::LookupError>(payload)
    })
    .await;
    match out {
        Ok(Ok(v)) => Json(v).into_response(),
        // 按错误类型给状态码：没匹配到不是网关错误，前端要能区分
        Ok(Err(e)) => {
            let (code, reason) = propose_error_status(&e);
            let mut body = serde_json::json!({
                "code": 3, "message": e.to_string(), "reason": reason, "ok": false,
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
            let code = lookup_error_status(&e);
            api_err(code, 3, e.to_string())
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mt_core::TrackMeta;

    /// #99：冲突判定必须走项目唯一归一化（简繁 / 全角 / 标点 / 空白 / 大小写）。
    ///
    /// 前端另写一份比较的话，「Abbey Road!」vs「Abbey Road」、「為了你」vs「为了你」
    /// 会被误报成两个答案——复核页就会把「两个源同意」标成冲突。
    #[test]
    fn conflict_annotations_use_single_normalization() {
        let mut props = vec![
            serde_json::json!({
                "field": "title",
                "to": "Abbey Road!",
                "source": "musicbrainz",
                "alternatives": [
                    { "source": "discogs", "to": "abbey road" },
                    { "source": "qq", "to": "為了你 (Live)" },
                ],
            }),
            // 简繁差异不算冲突。
            serde_json::json!({
                "field": "artist",
                "to": "為了你",
                "alternatives": [{ "source": "qq", "to": "为了你" }],
            }),
            // 没有顶层值可比时不做判定。
            serde_json::json!({
                "field": "genre",
                "to": null,
                "alternatives": [{ "source": "qq", "to": "摇滚" }],
            }),
            // 无 alternatives 的旧提案：空数组，不是缺键。
            serde_json::json!({ "field": "year", "to": "2003" }),
        ];
        annotate_conflicts(&mut props);
        assert_eq!(
            props[0]["conflict_alternatives"],
            serde_json::json!([{ "source": "qq", "value": "為了你 (Live)" }]),
            "标点 / 大小写 / 空格归一后同值不算冲突，Live 版才是分歧"
        );
        assert_eq!(
            props[1]["conflict_alternatives"],
            serde_json::json!([]),
            "简繁差异归一后同值，不能报冲突"
        );
        assert_eq!(props[2]["conflict_alternatives"], serde_json::json!([]));
        assert_eq!(props[3]["conflict_alternatives"], serde_json::json!([]));
    }

    /// #99 写入闸：从 payload 里挑出真正冲突的字段，口径必须与复核页一致。
    ///
    /// 前端另写一份比较的话，「Abbey Road!」vs「abbey road」会被当成两个答案；
    /// 写盘侧同样只能有一个口径，否则复核页说「没事」、自动写入却拦下来。
    #[test]
    fn conflict_fields_use_same_normalization_as_view() {
        let payload = serde_json::json!({
            "proposals": [
                // 标点 / 大小写 / 空格归一后同值不算冲突；Live 版才是分歧。
                {
                    "field": "title",
                    "to": "Abbey Road!",
                    "alternatives": [
                        { "source": "discogs", "to": "abbey road" },
                        { "source": "qq", "to": "Abbey Road (Live)" }
                    ]
                },
                // 简繁差异归一后同值。
                {
                    "field": "artist",
                    "to": "為了你",
                    "alternatives": [{ "source": "qq", "to": "为了你" }]
                },
                // 空备选没有信息量。
                {
                    "field": "genre",
                    "to": "摇滚",
                    "alternatives": [{ "source": "qq", "to": "  " }]
                },
                // 旧提案没有 alternatives。
                { "field": "year", "to": "2003" }
            ]
        });
        assert_eq!(
            conflict_fields(&payload),
            vec!["title".to_string()],
            "只有归一化后确实不同的字段才算冲突"
        );
    }

    /// 同值多源是「大家同意」的证据，不是冲突：不能因为带了 alternatives 就拦写。
    #[test]
    fn conflict_fields_treat_same_value_as_agreement() {
        let payload = serde_json::json!({
            "proposals": [{
                "field": "title",
                "to": "晴天",
                "source": "nfo",
                "alternatives": [{ "source": "qq", "to": "晴天", "score": 0.9 }]
            }]
        });
        assert!(conflict_fields(&payload).is_empty());
    }

    /// 坏/旧 payload 不能 panic，也不能凭空造冲突。
    #[test]
    fn conflict_fields_handles_missing_proposals_and_values() {
        assert!(conflict_fields(&serde_json::json!({ "ok": true })).is_empty());
        assert!(conflict_fields(&serde_json::json!({ "proposals": "bad" })).is_empty());
        let payload = serde_json::json!({
            "proposals": [
                { "to": "没有字段名" },
                { "field": "album", "to": null, "alternatives": [{ "source": "qq", "to": "x" }] }
            ]
        });
        assert!(
            conflict_fields(&payload).is_empty(),
            "缺字段名 / 缺顶层值都判不了冲突"
        );
    }

    /// 提案 payload 里的分差要被读出来，交给写入侧的覆盖闸；
    /// 旧提案没有这个键时必须返回 None（写入侧据此保持原行为，不误判成 0）。
    #[test]
    fn proposal_margin_reads_top_level_only() {
        assert_eq!(
            proposal_margin(r#"{"margin":0.12,"proposals":[]}"#),
            Some(0.12)
        );
        assert_eq!(proposal_margin(r#"{"proposals":[]}"#), None);
        assert_eq!(proposal_margin("not json"), None);
        // 字段级 proposals 里就算有 margin 也不算——它回答的是候选之间的分差
        assert_eq!(
            proposal_margin(r#"{"proposals":[{"field":"title","margin":0.9}]}"#),
            None
        );
        assert_eq!(proposal_margin(r#"{"margin":null}"#), None);
    }

    /// apply_all 的后台线程在 spawn 时读 MT_NO_WORKERS：外部一旦设了 all/2，
    /// worker 会直接返回、不写 job，令「不得产生副作用」的测试假绿。
    /// 两个 apply_all 端到端测试共用此守卫；RAII 在测试结束时恢复原值。
    /// 环境变量是进程级全局量，必须用进程内锁串行到观察窗结束，否则先结束的
    /// 测试把 all 还原后，仍在观察窗内的另一个测试会假绿。用 tokio::sync::Mutex：
    /// guard 跨 await，clippy -D warnings 禁止跨 await 持有阻塞式 std Mutex。
    /// crate 顶层 forbid(unsafe_code)，且 Rust 2024 的 std::env::set_var 是 unsafe，
    /// 故复用已有依赖 dotenvy 的安全 setter；空串与「未设置」对该变量的读取方等价。
    static NO_WORKERS_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    struct NoWorkersGuard {
        original: Option<String>,
        // 声明顺序保证 Drop::drop 先恢复 env，随后字段析构才释放锁。
        _env_slot: tokio::sync::MutexGuard<'static, ()>,
    }

    impl NoWorkersGuard {
        async fn install() -> Self {
            let env_slot = NO_WORKERS_ENV_LOCK.lock().await;
            let original = std::env::var("MT_NO_WORKERS").ok();
            let _ = dotenvy::from_read_override(std::io::Cursor::new(b"MT_NO_WORKERS=\n"));
            Self {
                original,
                _env_slot: env_slot,
            }
        }
    }

    impl Drop for NoWorkersGuard {
        fn drop(&mut self) {
            if let Some(value) = &self.original {
                let mut content = b"MT_NO_WORKERS=".to_vec();
                content.extend_from_slice(value.as_bytes());
                content.push(b'\n');
                let _ = dotenvy::from_read_override(std::io::Cursor::new(content));
            }
            // 原本未设置时保留空串：对本变量的读取方与未设置语义一致。
            // _env_slot 在 Drop::drop 返回后析构：先恢复 env，再放行下一个测试。
        }
    }

    /// apply_all 两个端到端测试共用的临时目录 RAII 守卫（issue #264 / PR234-L1）：
    /// 目录一创建就安装，断言 panic 的 unwind 路径也能清理，不再靠尾部手工调用。
    struct DirGuard {
        dir: std::path::PathBuf,
    }

    impl DirGuard {
        fn install(dir: &std::path::Path) -> Self {
            // 清掉上一次崩溃遗留的同名目录，随后由 Drop 负责最终清理。
            let _ = std::fs::remove_dir_all(dir);
            Self {
                dir: dir.to_path_buf(),
            }
        }
    }

    impl Drop for DirGuard {
        fn drop(&mut self) {
            // worker 写完 job 终态后还会做补封面收尾，可能仍在写这个目录。
            // 单次 remove_dir_all（或固定 sleep）会撞上未关闭的文件句柄；
            // 改成有界重试，让清理最终一致，不再靠时序赌运气。
            for _ in 0..20 {
                if !self.dir.exists() || std::fs::remove_dir_all(&self.dir).is_ok() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        }
    }

    /// 轮询等待谓词成立（20ms × 250 ≈ 5s）；超时 panic 带上下文。
    fn wait_until(mut predicate: impl FnMut() -> bool, what: &str) {
        for _ in 0..250 {
            if predicate() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("等待超时：{what}");
    }

    /// 最近一条 scrape-apply 任务：(id, status, progress, total, error)。
    fn latest_apply_job(
        db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
    ) -> Option<(i64, String, i64, i64, String)> {
        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(
            "SELECT id, status, progress, total, COALESCE(error, '') FROM job
             WHERE kind='scrape-apply' ORDER BY id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .ok()
    }

    /// 等 apply 任务出现（worker 在 spawn 之后才建 job 行）。
    fn wait_new_apply_job(
        db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
    ) -> (i64, String, i64) {
        for _ in 0..250 {
            if let Some((id, status, progress, _, _)) = latest_apply_job(db) {
                return (id, status, progress);
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("scrape-apply 任务 5 秒内未创建");
    }

    /// 等一个 id 大于 `after` 的 apply 任务出现（同一夹具里连跑两次时用；
    /// `wait_new_apply_job` 只适合夹具里的第一次）。
    fn wait_apply_job_after(
        db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
        after: i64,
    ) -> i64 {
        for _ in 0..250 {
            if let Some((id, _, _, _, _)) = latest_apply_job(db)
                && id > after
            {
                return id;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("scrape-apply 未在 5 秒内创建新任务（after={after}）");
    }

    /// 等 apply 任务真正静止：终态 + 无 `applying` 行 + 进度连续一个静默窗不变。
    ///
    /// 「连续两次读数相同」不够：循环每项之间还有 150ms 节流，取消晚生效的
    /// 实现可能刚好卡在两次读数之间继续领取下一项。静默窗取 500ms（>3×节流），
    /// 任何后续领取都会在窗口内改变进度，从而重置观察。
    fn wait_apply_job_terminal(
        db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
        job_id: i64,
        terminal: &[&str],
    ) -> (String, i64, i64, String) {
        const QUIET: std::time::Duration = std::time::Duration::from_millis(500);
        let mut last: Option<((String, i64, i64), std::time::Instant)> = None;
        for _ in 0..2000 {
            let job = latest_apply_job(db);
            let applying = proposal_status_count(db, "applying");
            let now = std::time::Instant::now();
            let terminal_read = match job {
                Some((id, status, progress, total, error))
                    if id == job_id && terminal.contains(&status.as_str()) && applying == 0 =>
                {
                    Some((status, progress, total, error))
                }
                _ => None,
            };
            if let Some((status, progress, total, error)) = terminal_read {
                let sig = (status.clone(), progress, total);
                match &last {
                    Some((seen, since)) if *seen == sig => {
                        if now.duration_since(*since) >= QUIET {
                            return (status, progress, total, error);
                        }
                    }
                    _ => last = Some((sig, now)),
                }
            } else {
                last = None;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!(
            "scrape-apply job {job_id} 40 秒内未静止到终态 {terminal:?}：{:?}（applying={}）",
            latest_apply_job(db),
            proposal_status_count(db, "applying")
        );
    }

    fn proposal_status_count(
        db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
        status: &str,
    ) -> i64 {
        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(
            "SELECT count(*) FROM scrape_proposal WHERE status=?1",
            params![status],
            |r| r.get(0),
        )
        .unwrap()
    }

    /// 提案状态快照：track_id → status，按 track_id 排序（用于比对暂停前后）。
    fn proposal_statuses(
        db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
    ) -> Vec<(i64, String)> {
        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn
            .prepare("SELECT track_id, status FROM scrape_proposal ORDER BY track_id")
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    }

    fn tag_version_count(
        db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
        track_id: i64,
    ) -> i64 {
        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(
            "SELECT count(*) FROM tag_version WHERE track_id=?1",
            params![track_id],
            |r| r.get(0),
        )
        .unwrap()
    }

    fn tag_title(
        db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
        track_id: i64,
    ) -> Option<String> {
        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(
            "SELECT title FROM tag WHERE track_id=?1",
            params![track_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .ok()
        .flatten()
    }

    /// schema 驱动的全库快照：枚举 `sqlite_master` 的每张普通表，逐行折叠成
    /// `(table, rows, hash)`。用于证明只读路径没有写**任何**表，而不是只挑几张
    /// 关键表数一数（漏表就等于给未来新增的写入面留后门）。
    fn full_db_snapshot(
        db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
    ) -> Vec<(String, i64, u64)> {
        use std::hash::{Hash, Hasher};

        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        let tables: Vec<String> = {
            let mut stmt = conn
                .prepare(
                    "SELECT name FROM sqlite_master WHERE type='table'
                     AND name NOT LIKE 'sqlite_%' ORDER BY name",
                )
                .unwrap();
            stmt.query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        tables
            .into_iter()
            .map(|table| {
                let columns: Vec<String> = {
                    let mut stmt = conn
                        .prepare(&format!("PRAGMA table_info(\"{table}\")"))
                        .unwrap();
                    stmt.query_map([], |r| r.get::<_, String>(1))
                        .unwrap()
                        .collect::<Result<_, _>>()
                        .unwrap()
                };
                let expr = columns
                    .iter()
                    .map(|c| format!("quote(\"{c}\")"))
                    .collect::<Vec<_>>()
                    .join("||'|'||");
                let mut stmt = conn
                    .prepare(&format!("SELECT {expr} FROM \"{table}\" ORDER BY 1"))
                    .unwrap();
                let rows = stmt
                    .query_map([], |r| r.get::<_, Option<String>>(0))
                    .unwrap();
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                let mut count = 0i64;
                for row in rows {
                    row.unwrap().unwrap_or_default().hash(&mut hasher);
                    count += 1;
                }
                (table, count, hasher.finish())
            })
            .collect()
    }

    /// 批量 apply 端到端夹具：每条 `(track_id, score)` 预置一条 title 补空提案
    /// （tag.title 为空 → L1「只补空」放行，确实会写库）。`cover_at` 非空让
    /// 自动补封面提前返回，测试全程离线。
    struct ApplyFixture {
        _no_workers: NoWorkersGuard,
        _dir: DirGuard,
        st: AppState,
    }

    async fn apply_fixture(name: &str, tracks: &[(i64, f64)]) -> ApplyFixture {
        apply_fixture_with_source(name, tracks, "qq").await
    }

    /// 同 `apply_fixture`，但提案 payload 的源名可换（#500）。
    ///
    /// 「按档降级」按 `<源>|<置信度档>|<文件类型>` 查表，所以源名一旦被写死成 `qq`，
    /// 只有 `qq` 那一档的失准会生效。要测出这种改坏，就必须有一条**非 qq 源**的用例。
    async fn apply_fixture_with_source(
        name: &str,
        tracks: &[(i64, f64)],
        source: &str,
    ) -> ApplyFixture {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "mt-scrape-batch-{name}-{}-{seq}",
            std::process::id()
        ));
        let dir_guard = DirGuard::install(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("t.db");
        let conn = mt_db::open_migrated(&db_path).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/music')",
            [],
        )
        .unwrap();
        for (id, score) in tracks {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, cover_at)
                 VALUES (?1, 1, ?2, ?2, 1)",
                params![id, format!("t{id}.mp3")],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO scrape_proposal
                    (track_id, status, score, payload, retry_count, next_retry_at, fp_miss_retried, updated_at)
                 VALUES (?1, 'pending', ?2, ?3, 0, 0, 0, unixepoch())",
                params![
                    id,
                    *score,
                    serde_json::json!({
                        "ok": false,
                        "proposals": [{
                            "field": "title",
                            "from": null,
                            "to": format!("t{id}-title"),
                            "source": source,
                        }],
                        "score": score,
                        "reason": "文本召回",
                    })
                    .to_string()
                ],
            )
            .unwrap();
        }
        let db = std::sync::Arc::new(std::sync::Mutex::new(conn));
        let st = AppState {
            data_dir: dir.clone(),
            db_path,
            music_dir: None,
            read_only: false,
            db: db.clone(),
            auth: std::sync::Arc::new(crate::auth::Auth::new(None, None, false)),
            jobs: crate::jobs::JobHub::new(db),
            cancel: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        };
        ApplyFixture {
            _no_workers: NoWorkersGuard::install().await,
            _dir: dir_guard,
            st,
        }
    }

    /// recheck 生命周期用例的假提案：不碰网络，只产出带建议的 pending 结果。
    fn fake_recheck_outcome(track_id: i64) -> ProposeOutcome {
        ProposeOutcome {
            ok: false,
            score: Some(0.9),
            proposals: vec![musicbrainz::Proposal {
                script_only: false,
                field: "title".into(),
                from: Some("旧标题".into()),
                to: format!("t{track_id}-title"),
                source: "qq".into(),
                alternatives: Vec::new(),
            }],
            evidence: Vec::new(),
            reason: Some("recheck test".into()),
            fingerprint_miss: false,
            margin: None,
            ambiguous: None,
            top_score: None,
            second_score: None,
            known: None,
            field_confidence: None,
        }
    }

    /// scrape-recheck 生命周期夹具：内存库 + 3 首待重查曲目 + 一条 running 任务。
    fn recheck_fixture() -> (
        std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
        i64,
        Vec<i64>,
    ) {
        let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/music')",
            [],
        )
        .unwrap();
        for id in 1..=3i64 {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key)
                 VALUES (?1, 1, ?2, ?2)",
                params![id, format!("t{id}.mp3")],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO job (kind, status, progress, total, heartbeat_at)
             VALUES ('scrape-recheck', 'running', 0, 3, unixepoch())",
            [],
        )
        .unwrap();
        let job_id = conn.last_insert_rowid();
        (
            std::sync::Arc::new(std::sync::Mutex::new(conn)),
            job_id,
            vec![1, 2, 3],
        )
    }

    fn set_job_status(
        db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
        job_id: i64,
        status: &str,
    ) {
        db.lock()
            .unwrap_or_else(|e| e.into_inner())
            .execute(
                "UPDATE job SET status=?2, updated_at=unixepoch() WHERE id=?1",
                params![job_id, status],
            )
            .unwrap();
    }

    fn recheck_job_state(
        db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
        job_id: i64,
    ) -> (String, i64, i64) {
        db.lock()
            .unwrap_or_else(|e| e.into_inner())
            .query_row(
                "SELECT status, progress, total FROM job WHERE id=?1",
                params![job_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap()
    }

    fn tag_db(rows: &[(i64, &str, &str)]) -> rusqlite::Connection {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE tag(track_id INTEGER PRIMARY KEY, album TEXT, artist TEXT,
             year INTEGER, title TEXT, track_no INTEGER, disc_no INTEGER, label TEXT,
             catalog_no TEXT, track_total INTEGER);",
        )
        .unwrap();
        for (id, album, artist) in rows {
            c.execute(
                "INSERT INTO tag(track_id, album, artist) VALUES (?1,?2,?3)",
                params![id, album, artist],
            )
            .unwrap();
        }
        c
    }

    fn stub_sources(album: &str) -> AlbumSources {
        AlbumSources {
            mb: Some(albumsource::ReleaseInfo {
                release_id: format!("rel-{album}"),
                album: album.to_string(),
                artist: None,
                year: Some(2003),
                track_count: Some(13),
            }),
            dg: None,
        }
    }

    /// issue #104：13 首同专辑（简繁 + 大小写差异）只发一次源查询，结果映射回每首。
    #[test]
    fn batch_groups_same_album_into_one_source_lookup() {
        let rows: Vec<(i64, &str, &str)> = (1..=13)
            .map(|i| {
                (
                    i,
                    if i % 2 == 0 { "樂與怒" } else { "乐与怒" },
                    if i % 3 == 0 { "BEYOND" } else { "Beyond" },
                )
            })
            .collect();
        let conn = tag_db(&rows);
        let ids: Vec<i64> = (1..=13).collect();
        let calls = std::cell::Cell::new(0);
        let fetched = album_sources_by_group(&conn, &ids, |_, album, artist| {
            calls.set(calls.get() + 1);
            assert_eq!(mt_core::search::normalized(album), "乐与怒");
            assert_eq!(
                artist.map(mt_core::search::normalized).unwrap_or_default(),
                "beyond"
            );
            AlbumSources::default()
        });
        assert_eq!(calls.get(), 1, "同专辑 13 首只应发一次源查询");
        assert_eq!(fetched.len(), 13, "每首都应拿到映射回来的源结果");
    }

    /// issue #104：聚合后每首结果与逐曲路径一致；不同专辑各自查一次，无专辑名不查。
    #[test]
    fn batch_grouping_matches_per_track_sources() {
        let rows = vec![(1i64, "A", "X"), (2, "A", "X"), (3, "B", "X"), (4, "", "X")];
        let conn = tag_db(&rows);
        let ids = vec![1, 2, 3, 4];
        let calls = std::cell::Cell::new(0);
        let grouped = album_sources_by_group(&conn, &ids, |_, album, _| {
            calls.set(calls.get() + 1);
            stub_sources(album)
        });
        assert_eq!(calls.get(), 2, "A 组一次 + B 组一次；无专辑名不查询");
        for (id, got) in ids.iter().zip(grouped.iter()) {
            let ctx = track_ctx(&conn, *id);
            let expected = match ctx.album.as_deref().filter(|a| !a.trim().is_empty()) {
                Some(a) => stub_sources(a),
                None => AlbumSources::default(),
            };
            assert_eq!(
                got.mb.as_ref().map(|r| r.release_id.clone()),
                expected.mb.as_ref().map(|r| r.release_id.clone()),
                "track {id} 聚合结果与逐曲路径不一致"
            );
        }
    }

    /// 确定性 DB：3 首同专辑曲目 + 生产可注入 seam 预置的 MB 发行缓存。
    /// 批量路径（album_sources_by_group）与逐曲路径（album_level_proposals）
    /// 因此读到同一份源结果，差异只可能来自两条路径的提案构造本身。
    fn album_source_fixture_db() -> rusqlite::Connection {
        let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
        // fixture 必须完全离线：MB 文本兜底与 QQ / 网易云兜底默认开启，
        // 不显式关掉的话 propose_one_core 仍可能触网，并改写进程级 retry/cooldown 状态。
        // 用 config::save 写活配置（source_enabled 每次读库，不依赖进程缓存），并断言确实关闭。
        for (id, key) in [
            ("text-fallback", "scrape.text_fallback"),
            ("qq", "qq.fallback"),
            ("netease", "netease.fallback"),
        ] {
            config::save(&conn, key, Some("0")).unwrap();
            assert_eq!(
                config::source_enabled(&conn, id),
                Some(false),
                "{key} 必须显式关闭，测试不得触网"
            );
        }
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/x')",
            [],
        )
        .unwrap();
        for id in 1..=3i64 {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (?1, 1, ?2, ?2)",
                params![id, format!("t{id}.mp3")],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO tag (track_id, album, artist, year, title, track_no)
                 VALUES (?1, '叶惠美', '周杰伦', NULL, ?2, ?3)",
                params![id, format!("曲{id}"), id as i32],
            )
            .unwrap();
        }
        // 用生产 seam 写缓存：不触网，且两条路径都读同一份确定源结果。
        albumsource::lookup_with(&conn, "叶惠美", Some("周杰伦"), |_| {
            Ok(vec![mt_sources::Candidate {
                source: Some("musicbrainz".into()),
                release_id: "rel-fixed".into(),
                title: "叶惠美".into(),
                artist: Some("周杰伦".into()),
                year: Some(2003),
                track_count: Some(3),
                extra: Default::default(),
            }])
        })
        .expect("预置发行缓存应成功");
        conn
    }

    /// #106 等价性回归：同专辑 3 首在批量路径与逐曲路径下，可写建议必须逐首一致。
    /// 跨 PR 冲突消解：origin/main 删除了 propose_one_with_sources，改走
    /// batch_propose_with 的 fetch/propose seam；fetch 复用生产分组加载，
    /// propose 复用生产核心提议。差异只能出在专辑级建议合并处。
    #[test]
    fn batch_proposals_match_sequential_for_same_tracks_and_sources() {
        let conn = album_source_fixture_db();
        let ids: Vec<i64> = vec![1, 2, 3];

        // 批量路径：核心逐曲提议 + 只为成功项按 (album, artist) 组抓一次源
        // （api_scrape_batch 的新内部 seam）。
        let batch_out = batch_propose_with(
            &conn,
            &ids,
            0.85,
            |conn, ok_ids| album_sources_by_group(conn, ok_ids, load_album_sources),
            |conn, id, min_score| {
                propose_one_core(conn, id, min_score, false).map_err(|e| e.to_string())
            },
        );
        let batch: Vec<serde_json::Value> = batch_out
            .iter()
            .map(|payload| payload["proposals"].clone())
            .collect();

        // 逐曲路径：每首单独走生产 propose_one（专辑级源结果来自同一份缓存）
        let sequential: Vec<serde_json::Value> = ids
            .iter()
            .map(|id| {
                let out = propose_one(&conn, *id, 0.85, false)
                    .unwrap_or_else(|e| panic!("逐曲路径 track {id} 失败：{e}"));
                out.to_payload()["proposals"].clone()
            })
            .collect();

        assert!(
            sequential
                .iter()
                .all(|p| p.as_array().is_some_and(|a| !a.is_empty())),
            "fixture 必须产出非空建议，避免两侧空集合相等造成假绿：{sequential:?}"
        );
        assert_eq!(
            batch.len(),
            ids.len(),
            "批量必须为每首产出一条结果：{batch:?}"
        );
        assert_eq!(
            batch, sequential,
            "批量与逐曲路径的可写建议必须逐首一致（#106 聚合不得改变语义）"
        );
    }

    // ---- issue #102 AC1：后台刮削也必须在 MB 关闭后零 MB 请求 ----

    /// `MT_MB_BASE` 是进程级环境变量：crate 顶层 `forbid(unsafe_code)`，Rust 2024 的
    /// `std::env::set_var` 是 unsafe，故复用已有依赖 dotenvy 的安全 setter（与本文件
    /// `NoWorkersGuard` 同一手法）。
    ///
    /// 但它**只负责让别的用例不打真实 MB**，不参与本用例的断言：
    /// `cargo test` 并行跑时任何线程都会读到 `MT_MB_BASE`，别的用例的真实 MB 路径
    /// （`coversource::tests::fill_with_reports_progress_and_can_cancel` 的 dry_run
    /// 补封面就会走到）不持这把锁，于是它们的请求会被打进「设置覆盖的那个用例」
    /// 的桩，把桩的计数污染成「全进程的 MB 请求数」而不是「本用例的」——实测
    /// 7 次全量跑红 1 次（issue #422）。所以计数桩由**线程级**覆盖
    /// （`mt_sources::musicbrainz::BaseOverrideGuard`）指向，见用例正文。
    static MB_BASE_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct MbBaseEnvGuard {
        original: Option<String>,
        // 声明在最后：`Drop::drop` 先恢复 env，随后字段析构才释放锁。
        _slot: std::sync::MutexGuard<'static, ()>,
    }

    impl MbBaseEnvGuard {
        fn install(base: &str) -> Self {
            let slot = MB_BASE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let original = std::env::var("MT_MB_BASE").ok();
            let _ =
                dotenvy::from_read_override(std::io::Cursor::new(format!("MT_MB_BASE={base}\n")));
            Self {
                original,
                _slot: slot,
            }
        }
    }

    impl Drop for MbBaseEnvGuard {
        fn drop(&mut self) {
            // 原本未设置时写空串：`musicbrainz::default_base()` 对空串按未设置处理。
            let content = match &self.original {
                Some(v) => format!("MT_MB_BASE={v}\n"),
                None => "MT_MB_BASE=\n".to_string(),
            };
            let _ = dotenvy::from_read_override(std::io::Cursor::new(content));
        }
    }

    /// 本地 MB 搜索桩：数「收到的请求条数」，回一条最小合法 release 搜索结果。
    /// 不依赖外网（仓内既有回环桩手法，见 `scripts/stub503.rs` 与
    /// `mt-sources/src/http.rs` 的 `ureq_client_surfaces_retry_after_header`）。
    struct MbStub {
        base: String,
        hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        /// 请求到达时刻（#105 AC2 的「时间断言」用：并发下 MB 请求仍要相隔 ≥1 秒）。
        times: std::sync::Arc<std::sync::Mutex<Vec<std::time::Instant>>>,
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl MbStub {
        fn start() -> Self {
            use std::io::{Read, Write};
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("绑定回环端口");
            let addr = listener.local_addr().expect("本地地址");
            listener.set_nonblocking(true).expect("非阻塞监听");
            let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let times = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (hits_srv, times_srv, stop_srv) = (hits.clone(), times.clone(), stop.clone());
            let handle = std::thread::spawn(move || {
                // 兜底截止时间：断言 panic 时桩线程也不会永久挂住测试进程。
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
                while !stop_srv.load(std::sync::atomic::Ordering::SeqCst)
                    && std::time::Instant::now() < deadline
                {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            hits_srv.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            times_srv
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .push(std::time::Instant::now());
                            let _ =
                                stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                            // 读到请求头结束（\r\n\r\n）再回响应，避免客户端看到 RST。
                            let mut seen = Vec::new();
                            let mut chunk = [0u8; 512];
                            loop {
                                match stream.read(&mut chunk) {
                                    Ok(0) => break,
                                    Ok(n) => {
                                        seen.extend_from_slice(&chunk[..n]);
                                        if seen.windows(4).any(|w| w == b"\r\n\r\n") {
                                            break;
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
                            let body = r#"{"releases":[{"id":"rel-stub","title":"叶惠美","artist-credit":[{"name":"周杰伦"}],"date":"2003-07-31","track-count":11}]}"#;
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            );
                            let _ = stream.write_all(resp.as_bytes());
                            let _ = stream.flush();
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(std::time::Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                base: format!("http://{addr}"),
                hits,
                times,
                stop,
                handle: Some(handle),
            }
        }

        /// 桩实际收到的请求条数（每条连接一次请求：响应带 Connection: close，
        /// 客户端不复用连接，故连接数即请求数）。
        fn hits(&self) -> usize {
            self.hits.load(std::sync::atomic::Ordering::SeqCst)
        }

        /// 请求到达时刻（按到达顺序）。用于「并发下请求速率有没有被放大」的时间断言。
        fn times(&self) -> Vec<std::time::Instant> {
            self.times.lock().unwrap_or_else(|e| e.into_inner()).clone()
        }
    }

    impl Drop for MbStub {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    /// 后台刮削夹具：一首带专辑/艺术家/标题的曲目。
    ///
    /// 只显式关掉 QQ / 网易云（它们会真的出网且与本 AC 无关）；**保留** MB 文本兜底，
    /// 这样 MB 在刮削路径上的两个调用点——文本兜底（`textsource`）与专辑级查询
    /// （`albumsource`）——都会被覆盖到。
    fn scrape_mb_fixture(mb_on: bool) -> rusqlite::Connection {
        let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
        for key in ["qq.fallback", "netease.fallback"] {
            config::save(&conn, key, Some("0")).unwrap();
        }
        if !mb_on {
            let mut list = crate::sources::defaults();
            list.iter_mut()
                .find(|s| s.id == "musicbrainz")
                .expect("defaults 含 MusicBrainz")
                .enabled = false;
            crate::sources::save(&conn, &list).unwrap();
        }
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/x')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (1, 1, 'a.mp3', 'a.mp3')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag (track_id, album, artist, year, title, track_no)
             VALUES (1, '叶惠美', '周杰伦', NULL, '晴天', 1)",
            [],
        )
        .unwrap();
        conn
    }

    /// 取观察点前清掉**进程级** MB 繁忙冷却（`mt_sources::retry`）。
    ///
    /// 这份冷却是**别的用例**（走真实 MB 且失败）留下的全局副作用，和本用例要
    /// 观测的「数据源开关是否挡住请求」无关。留着它，`run_guarded` 会在真正出网
    /// 之前直接快速失败、一个请求都不发，把对照组打成 0 命中（假红）；清掉只是
    /// 让本次观测从「冷却已结束」这一现实起点开始，不改变被测路径的语义
    /// （成功一次本来也会清除冷却）。
    fn clear_mb_cooldown() {
        mt_sources::retry::clear_busy();
    }

    /// issue #102 AC1：**后台刮削**（worker 入口 `lib.rs` → `propose_one_typed`）
    /// 在 MB 关闭后零 MB 请求；MB 开启时同一路径必须真的请求（对照组）。
    ///
    /// 观测方式：MB base 指向本地回环桩，桩自己数收到的请求条数。既不是「没报错」，
    /// 也不依赖外网；对照组让这个 0 无法用「这条路径本来就不出网」解释。
    ///
    /// 计数必须只含**本用例自己**的流量（issue #422）：两个桩分工如下——
    /// - `stub`（计数桩）：由**线程级**覆盖引导，只有本用例这条线程的请求会进来；
    /// - `shared`（共享桩）：进程级 `MT_MB_BASE` 指向它，让覆盖期内并发跑着的
    ///   别的用例继续打本地桩而不是真实 MB（否则它们的 503/超时会给进程级繁忙
    ///   冷却打标记，反而把本用例的对照组打成 0 命中）。它不参与任何断言。
    #[test]
    fn mb_off_scrape_entry_makes_zero_mb_requests() {
        let stub = MbStub::start();
        let shared = MbStub::start();
        let _env = MbBaseEnvGuard::install(&shared.base);
        // 本线程：覆盖成计数桩。别的线程读不到这条覆盖，所以它们的 MB 请求不会
        // 落进 `stub`（进程级 `MT_MB_BASE` 只能全进程改道，那样会把别人的请求
        // 一起数进来——实测 7 次全量跑红 1 次，left: 1）。
        let _own = mt_sources::musicbrainz::BaseOverrideGuard::install(&stub.base);
        // 代理是另一份进程级全局量（别的用例会整体替换 override map）：
        // 持有同一把守卫，避免 MB 请求被并发用例改道到代理、把桩的计数打歪。
        let _proxy = crate::tests::ProxyOverridesGuard::acquire();

        // ① MB 关闭：后台刮削零 MB 请求
        let off = scrape_mb_fixture(false);
        assert_eq!(
            config::source_enabled(&off, "musicbrainz"),
            Some(false),
            "夹具必须是「MB 关闭」"
        );
        let out =
            propose_one_typed(&off, 1, 0.85, false).expect("源关闭只能降级，不得把这首记成硬失败");
        assert_eq!(stub.hits(), 0, "MB 关闭后后台刮削不得发起任何 MB 请求");
        assert!(
            out.proposals.iter().all(|p| p.source != "musicbrainz"),
            "MB 关闭后不得产出 MB 建议：{:?}",
            out.proposals
        );

        // ② 对照组：MB 开启时同一路径必须真的请求
        let on = scrape_mb_fixture(true);
        assert_eq!(
            config::source_enabled(&on, "musicbrainz"),
            Some(true),
            "对照组必须是「MB 开启」"
        );
        // 别的用例留下的进程级繁忙冷却会让这条路径**在出网前**快速失败，
        // 一个请求都不发 → 对照组假红。观测前先清掉（与本用例的开关判定无关）。
        clear_mb_cooldown();
        let _ = propose_one_typed(&on, 1, 0.85, false);
        let hits = stub.hits();
        assert!(
            hits >= 1,
            "对照组：MB 开启后后台刮削必须请求 MB（否则①的 0 是真空断言），实际 {hits}"
        );
    }

    /// issue #422 回归守卫：计数桩的命中**只能来自安装覆盖的那条线程**。
    ///
    /// 历史实现把进程级 `MT_MB_BASE` 指到计数桩：并行跑着的别的用例（真实 MB
    /// 路径，例如 `coversource::tests::fill_with_reports_progress_and_can_cancel`
    /// 的 dry_run 补封面）构造 MB 客户端时会读到同一个 base，请求被打进本用例
    /// 的桩，`assert_eq!(hits, 0)` 于是数到别人的请求——实测 7 次全量跑红 1 次
    /// （`left: 1`，桩收到的查询是「专辑A/甲」「专辑C/丙」，不是本用例的夹具）。
    ///
    /// 现在覆盖是线程局部的：别的线程读到的仍是进程级 base（共享桩）。去掉这个
    /// 作用域（改回进程级覆盖/环境变量）时，本用例第二条断言会红。
    #[test]
    fn mb_base_override_is_thread_local_so_other_tests_cannot_inflate_hits() {
        let counted = MbStub::start();
        let shared = MbStub::start();
        let _env = MbBaseEnvGuard::install(&shared.base);
        let _own = mt_sources::musicbrainz::BaseOverrideGuard::install(&counted.base);
        // 代理 override 同样是进程级，别的用例会整体替换它：不持锁就可能把请求
        // 改道到代理，让「请求真的发出去了」这条对照失效。
        let _proxy = crate::tests::ProxyOverridesGuard::acquire();

        // 本线程：覆盖生效，请求会打到计数桩。
        assert_eq!(
            mt_sources::musicbrainz::default_base(),
            counted.base,
            "本线程必须被覆盖到计数桩"
        );

        // 另一条线程 = 并行跑着的别的用例：不得看到本线程的覆盖。
        let other_base = std::thread::spawn(mt_sources::musicbrainz::default_base)
            .join()
            .expect("探针线程不得 panic");
        assert_eq!(
            other_base, shared.base,
            "覆盖泄漏到别的线程：别的用例的 MB 请求会被算进本用例的计数（issue #422）"
        );

        // 而且它真的发一次 MB 请求：打到它自己的共享桩，计数桩必须保持 0。
        std::thread::spawn(|| {
            // 先清掉别的用例可能留下的进程级繁忙冷却，否则这条请求会在出网前
            // 直接快速失败，让下面的「对照」变成假红（见 `clear_mb_cooldown`）。
            clear_mb_cooldown();
            let q = mt_sources::musicbrainz::ReleaseQuery {
                title: "别的用例的专辑".into(),
                artist: Some("别的用例的歌手".into()),
            };
            let _ = mt_sources::MusicBrainz::default().search_release(&q);
        })
        .join()
        .expect("出网线程不得 panic");
        assert!(
            shared.hits() >= 1,
            "对照：别的线程的 MB 请求必须真的打到它自己的桩（否则下面的 0 是真空断言）"
        );
        assert_eq!(
            counted.hits(),
            0,
            "别的线程的 MB 请求不得计入本用例的计数桩"
        );
    }

    /// 回归（issue #207）：MB 专辑级查询 miss（Ok(None)）时，Discogs 必须独立兜底，
    /// 把 year / track_no / label 三类提案合并进同一个返回列表（#41）。
    /// fixture 全离线：MB 显式关闭，Discogs token + 带详情的 DiscogsInfo 通过生产 seam
    /// 预置进 preference 缓存，album_level_proposals 不触网。
    #[test]
    fn mb_miss_discogs_fallback_proposals_merge() {
        let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");

        // MB 关闭 → albumsource::lookup_with 在缓存 miss 时直接 Ok(None)，不出网。
        let mut sources = crate::sources::defaults();
        sources
            .iter_mut()
            .find(|s| s.id == "musicbrainz")
            .expect("默认源清单应含 musicbrainz")
            .enabled = false;
        crate::sources::save(&conn, &sources).unwrap();

        // Discogs 打开 + 测试 token：lookup 在缓存检查前先看 enabled/token，
        // 两者缺一都会在读到缓存前就返回 None（假绿）。
        discogssource::save(
            &conn,
            &discogssource::Config {
                enabled: true,
                token: "test-token-207".into(),
            },
        )
        .unwrap();

        // 生产注入 seam 预置带详情的 Discogs 缓存：year / label / track_titles
        // 都来自详情；曲2 在 tracklist 第 2 位，用来验证曲序建议。
        let seeded = discogssource::lookup_with_detail(
            &conn,
            "叶惠美",
            Some("周杰伦"),
            |_| {
                Ok(vec![mt_sources::Candidate {
                    source: Some("discogs".into()),
                    release_id: "9".into(),
                    title: "叶惠美".into(),
                    artist: Some("周杰伦".into()),
                    year: Some(2003),
                    track_count: None,
                    extra: Default::default(),
                }])
            },
            |_| {
                Ok(mt_sources::DiscogsRelease {
                    id: 9,
                    title: "叶惠美".into(),
                    year: Some(2003),
                    artists: vec!["周杰伦".into()],
                    labels: vec![("华纳".into(), "cat-207".into())],
                    formats: vec!["CD".into()],
                    track_titles: vec!["曲1".into(), "曲2".into(), "曲3".into()],
                    track_positions: vec![
                        Some("1-01".into()),
                        Some("1-02".into()),
                        Some("1-03".into()),
                    ],
                    track_composers: Vec::new(),
                    genres: Vec::new(),
                    cover_url: Some("https://img/cover.jpg".into()),
                    images: Vec::new(),
                })
            },
        )
        .expect("预置 Discogs 缓存应成功")
        .expect("Discogs 应命中注入候选");
        assert_eq!(seeded.year, Some(2003));
        assert_eq!(seeded.label.as_deref(), Some("华纳"));
        assert_eq!(seeded.track_titles.len(), 3);

        // 本地缺 year / label / catalog_no / track_total，曲序故意写错（1 vs 2）。
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/x')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (1, 1, 't1.mp3', 't1.mp3')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag (track_id, album, artist, year, title, track_no) \
             VALUES (1, '叶惠美', '周杰伦', NULL, '曲2', 1)",
            [],
        )
        .unwrap();

        // 锁死前置条件，避免两侧都空让断言假绿：MB 确实 miss、Discogs 确实开启。
        assert!(
            albumsource::lookup(&conn, "叶惠美", Some("周杰伦"))
                .expect("MB 查询不应报错")
                .is_none(),
            "前置条件：MB 必须 miss"
        );
        assert!(
            discogssource::load(&conn).enabled,
            "前置条件：Discogs 必须开启"
        );

        let proposals = album_level_proposals(&conn, 1);
        let has = |field: &str, to: &str| {
            proposals
                .iter()
                .any(|p| p.field == field && p.to == to && p.source == "discogs")
        };
        assert!(
            has("year", "2003"),
            "MB miss 后 Discogs 必须补 year：{proposals:?}"
        );
        assert!(
            has("track_no", "2"),
            "MB miss 后 Discogs 必须补 track_no：{proposals:?}"
        );
        assert!(
            has("extra:label", "华纳"),
            "MB miss 后 Discogs 必须补 label：{proposals:?}"
        );
        assert!(
            proposals.iter().all(|p| p.source != "musicbrainz"),
            "MB miss 时不应有 MB 来源提案：{proposals:?}"
        );
        // 三个来源函数（proposals / extra_field_proposals / track_no_proposal）
        // 的结果必须合并进同一列表，不互相覆盖、不重复。
        let fields: Vec<&str> = proposals.iter().map(|p| p.field.as_str()).collect();
        for field in ["year", "track_no", "extra:label"] {
            assert_eq!(
                fields.iter().filter(|f| **f == field).count(),
                1,
                "{field} 合并后应恰好出现一次：{proposals:?}"
            );
        }
    }

    /// R17-F88-2 / #219：M19 迁移新增的 label / catalog_no / track_total 三列
    /// 必须被 track_ctx 按列名读出。全离线确定性 fixture：迁移库 + 真实列名写入。
    fn migrated_track_ctx_db() -> rusqlite::Connection {
        let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/x')",
            [],
        )
        .unwrap();
        for id in 1..=2i64 {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (?1, 1, ?2, ?2)",
                params![id, format!("t{id}.mp3")],
            )
            .unwrap();
        }
        // track 1：三列都有真实值；track 2：三列都未写（NULL）。
        conn.execute(
            "INSERT INTO tag (track_id, album, artist, year, title, track_no,
                              label, catalog_no, track_total)
             VALUES (1, '叶惠美', '周杰伦', 2003, '曲1', 1, '华纳', 'CAT-2003', 13)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag (track_id, album, artist, year, title, track_no)
             VALUES (2, '乐与怒', 'Beyond', 1992, '曲2', 2)",
            [],
        )
        .unwrap();
        conn
    }

    #[test]
    fn track_ctx_reads_extra_columns_after_migration() {
        let conn = migrated_track_ctx_db();
        let ctx = track_ctx(&conn, 1);
        assert_eq!(ctx.album.as_deref(), Some("叶惠美"));
        assert_eq!(ctx.artist.as_deref(), Some("周杰伦"));
        assert_eq!(ctx.year, Some(2003));
        assert_eq!(ctx.title.as_deref(), Some("曲1"));
        assert_eq!(ctx.track_no, Some(1));
        assert_eq!(ctx.label.as_deref(), Some("华纳"), "迁移后 label 必须读出");
        assert_eq!(
            ctx.catalog_no.as_deref(),
            Some("CAT-2003"),
            "迁移后 catalog_no 必须读出"
        );
        assert_eq!(ctx.track_total, Some(13), "迁移后 track_total 必须读出 i32");
    }

    #[test]
    fn track_ctx_missing_extra_columns_never_produce_wrong_values() {
        let conn = migrated_track_ctx_db();
        let ctx = track_ctx(&conn, 2);
        assert_eq!(ctx.album.as_deref(), Some("乐与怒"), "基础列仍应正常读取");
        assert_eq!(ctx.track_no, Some(2));
        assert_eq!(ctx.label, None, "NULL label 不得变成空串/占位值");
        assert_eq!(ctx.catalog_no, None, "NULL catalog_no 不得变成空串/占位值");
        assert_eq!(ctx.track_total, None, "NULL track_total 不得变成 0");

        // 未迁移的旧库没有这三列：查询失败只能回退到默认值，不能拼出错值。
        let legacy = rusqlite::Connection::open_in_memory().unwrap();
        legacy
            .execute_batch(
                "CREATE TABLE tag(track_id INTEGER PRIMARY KEY, album TEXT, artist TEXT,
                  year INTEGER, title TEXT, track_no INTEGER);
                 INSERT INTO tag(track_id, album, artist, year, title, track_no)
                 VALUES (1, '旧库', 'X', 2000, '曲', 1);",
            )
            .unwrap();
        let legacy_ctx = track_ctx(&legacy, 1);
        assert_eq!(legacy_ctx.label, None);
        assert_eq!(legacy_ctx.catalog_no, None);
        assert_eq!(legacy_ctx.track_total, None);
    }

    /// 提案 → 写模型 → track_ctx 回读闭环：extra:* 必须落到强类型列，
    /// 且写回的列名与 track_ctx 读取的列名一致。
    #[test]
    fn extra_proposals_reach_typed_write_model_and_track_ctx_round_trip() {
        let conn = migrated_track_ctx_db();
        let mut sources = crate::sources::defaults();
        sources
            .iter_mut()
            .find(|s| s.id == "musicbrainz")
            .expect("默认源清单应含 musicbrainz")
            .enabled = false;
        crate::sources::save(&conn, &sources).unwrap();
        discogssource::save(
            &conn,
            &discogssource::Config {
                enabled: true,
                token: "test-token-219".into(),
            },
        )
        .unwrap();
        let titles: Vec<String> = (1..=13).map(|i| format!("曲{i}")).collect();
        let seeded = discogssource::lookup_with_detail(
            &conn,
            "乐与怒",
            Some("Beyond"),
            |_| {
                Ok(vec![mt_sources::Candidate {
                    source: Some("discogs".into()),
                    release_id: "219".into(),
                    title: "乐与怒".into(),
                    artist: Some("Beyond".into()),
                    year: Some(1992),
                    track_count: None,
                    extra: Default::default(),
                }])
            },
            |_| {
                Ok(mt_sources::DiscogsRelease {
                    id: 219,
                    title: "乐与怒".into(),
                    year: Some(1992),
                    artists: vec!["Beyond".into()],
                    labels: vec![("华纳".into(), "CAT-219".into())],
                    formats: vec!["CD".into()],
                    track_titles: titles.clone(),
                    track_positions: (1..=titles.len())
                        .map(|i| Some(format!("1-{i:02}")))
                        .collect(),
                    track_composers: Vec::new(),
                    genres: Vec::new(),
                    cover_url: Some("https://img/cover.jpg".into()),
                    images: Vec::new(),
                })
            },
        )
        .expect("预置 Discogs 缓存应成功")
        .expect("Discogs 应命中注入候选");
        assert_eq!(seeded.track_count, Some(13));

        // track 2 本地三列均为 NULL → 必须产生三条 extra:* 提案。
        let proposals = album_level_proposals(&conn, 2);
        let proposal = |field: &str| {
            proposals
                .iter()
                .find(|p| p.field == field && p.source == "discogs")
                .unwrap_or_else(|| panic!("缺少 {field} 提案：{proposals:?}"))
        };
        let label_p = proposal("extra:label");
        let catno_p = proposal("extra:catalog_no");
        let total_p = proposal("extra:track_total");
        assert_eq!(label_p.to, "华纳");
        assert_eq!(catno_p.to, "CAT-219");
        assert_eq!(total_p.to, "13");

        // 生产共享映射（Field::from_key → TagSet::set_extra）模拟接受提案。
        let mut tags = mt_core::TagSet::default();
        for p in [label_p, catno_p, total_p] {
            let field = mt_core::Field::from_key(&p.field).expect("extra:* 必须可解析");
            match field {
                mt_core::Field::Extra(k) => tags.set_extra(&k, Some(p.to.clone())),
                other => panic!("extra 提案不应解析为 {other:?}"),
            }
        }
        assert_eq!(tags.label.as_deref(), Some("华纳"));
        assert_eq!(tags.catalog_no.as_deref(), Some("CAT-219"));
        assert_eq!(
            tags.track_total,
            Some(13),
            "extra:track_total 必须落到 i32 强类型列"
        );

        // 写回同名三列再由 track_ctx 读回：提案写模型与读取列必须对齐。
        conn.execute(
            "UPDATE tag SET label = ?1, catalog_no = ?2, track_total = ?3 WHERE track_id = 2",
            params![tags.label, tags.catalog_no, tags.track_total],
        )
        .unwrap();
        let ctx = track_ctx(&conn, 2);
        assert_eq!(ctx.label, tags.label);
        assert_eq!(ctx.catalog_no, tags.catalog_no);
        assert_eq!(ctx.track_total, tags.track_total);
    }

    /// R51-5：批量 seam 按位置消费 fetch 结果，锁死「不同专辑 A/B/C 输入时返回值
    /// 严格等长同序」的契约；输入 id 故意乱序，排除「恰好按排序返回」的巧合。
    /// 现有实现本就满足契约，故本测试为 GREEN-only（无可失败前置条件）。
    #[test]
    fn album_sources_by_group_returns_equal_length_in_input_order() {
        let rows = vec![(1i64, "A", "X"), (2, "B", "X"), (3, "C", "X")];
        let conn = tag_db(&rows);
        let ids = vec![3, 1, 2]; // 乱序输入：期望源顺序 C, A, B
        let fetched = album_sources_by_group(&conn, &ids, |_, album, _| stub_sources(album));
        assert_eq!(fetched.len(), ids.len(), "返回值必须与输入 id 等长");
        let expected_album = ["C", "A", "B"];
        for (got, album) in fetched.iter().zip(expected_album.iter()) {
            assert_eq!(
                got.mb.as_ref().map(|r| r.album.as_str()),
                Some(*album),
                "第 n 项源必须对应第 n 个输入 id 的专辑（等长同序契约）"
            );
        }
    }

    /// R44-F125-1：批量路径的每一首都必须发出与单点路径相同的完成事件。
    /// 否则 30–60 秒的批次（10 首 × AcoustID + MB）在日志里完全不可观测。
    #[test]
    fn batch_propose_emits_one_completion_event_per_track() {
        use std::fmt;
        use std::sync::{Arc, Mutex};
        use tracing::field::{Field, Visit};
        use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

        #[derive(Default, Debug)]
        struct Captured {
            track_id: Option<i64>,
            ok: Option<bool>,
            score: Option<String>,
            fields: Option<u64>,
            sources: Option<String>,
            fingerprint_miss: Option<bool>,
            reason: Option<String>,
            message: Option<String>,
        }

        impl Visit for Captured {
            fn record_i64(&mut self, field: &Field, value: i64) {
                if field.name() == "track_id" {
                    self.track_id = Some(value);
                }
            }
            fn record_u64(&mut self, field: &Field, value: u64) {
                if field.name() == "fields" {
                    self.fields = Some(value);
                }
            }
            fn record_f64(&mut self, field: &Field, value: f64) {
                if field.name() == "score" {
                    self.score = Some(value.to_string());
                }
            }
            fn record_bool(&mut self, field: &Field, value: bool) {
                match field.name() {
                    "ok" => self.ok = Some(value),
                    "fingerprint_miss" => self.fingerprint_miss = Some(value),
                    _ => {}
                }
            }
            fn record_str(&mut self, field: &Field, value: &str) {
                if field.name() == "reason" {
                    self.reason = Some(value.to_string());
                }
            }
            fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
                match field.name() {
                    "score" => self.score = Some(format!("{value:?}")),
                    "sources" => self.sources = Some(format!("{value:?}")),
                    "message" => self.message = Some(format!("{value:?}")),
                    _ => {}
                }
            }
        }

        struct Capture(Arc<Mutex<Vec<Captured>>>);
        impl<S: tracing::Subscriber> Layer<S> for Capture {
            fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
                if event.metadata().target() != "mt_server::propose" {
                    return;
                }
                let mut c = Captured::default();
                event.record(&mut c);
                self.0.lock().unwrap().push(c);
            }
        }

        let events = Arc::new(Mutex::new(Vec::new()));
        let subscriber = tracing_subscriber::registry().with(Capture(events.clone()));
        let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
        tracing::subscriber::with_default(subscriber, || {
            // 跨 PR 冲突消解（R51-2）：#153 把 propose_one_with_sources 换成
            // batch_propose_with，这里改用新 seam；fetch 注入空源（等价原
            // AlbumSources::default()），propose 仍是真实离线核心提议。
            batch_propose_with(
                &conn,
                &[11i64, 12],
                0.85,
                // R51-5：fetch 返回值必须与 ok_ids 等长同序；每首注入一份空源，
                // 与原来的 Vec::new()（逐首取 default）语义完全等价。
                |_conn, ok_ids| vec![AlbumSources::default(); ok_ids.len()],
                |_conn, id, _min_score| {
                    Ok(ProposeOutcome {
                        ok: false,
                        score: None,
                        proposals: Vec::new(),
                        evidence: Vec::new(),
                        reason: Some(format!("track {id} 已转文本召回")),
                        fingerprint_miss: true,
                        margin: None,
                        ambiguous: None,
                        top_score: None,
                        second_score: None,
                        known: None,
                        field_confidence: None,
                    })
                },
            );
        });

        let got = events.lock().unwrap();
        assert_eq!(
            got.len(),
            2,
            "批量每首都要有一条 mt_server::propose 完成事件，实际 {got:?}"
        );
        let ids: Vec<i64> = got.iter().filter_map(|e| e.track_id).collect();
        assert_eq!(ids, vec![11, 12], "每条事件要带对应曲目 id：{got:?}");
        for e in got.iter() {
            // 离线路径没有匹配分数，tracing 对 None 不落字段（"as available"），
            // 因此这里只断言确实可用的字段都发出了。
            assert!(e.ok.is_some(), "ok 字段缺失：{e:?}");
            assert!(
                e.fields.is_some() && e.sources.is_some(),
                "字段计数/来源缺失：{e:?}"
            );
            assert!(e.fingerprint_miss.is_some(), "fingerprint_miss 缺失：{e:?}");
            assert!(
                e.reason
                    .as_deref()
                    .is_some_and(|r| r.contains("已转文本召回")),
                "reason 应保留文本召回原因：{e:?}"
            );
            assert_eq!(
                e.message.as_deref(),
                Some("propose: 完成"),
                "完成事件消息：{e:?}"
            );
        }
    }

    fn local() -> TrackMeta {
        TrackMeta {
            title: Some("晴天".into()),
            artist: Some("周杰伦".into()),
            album: Some("叶惠美".into()),
            duration_sec: 269,
            track_no: Some(3),
            year: Some(2003),
            source_trust: 1.0,
            album_artist: None,
            disc_no: None,
        }
    }

    fn hit(
        source: &str,
        title: &str,
        artist: &str,
        fingerprint_miss: bool,
    ) -> textsource::UnifiedHit {
        textsource::UnifiedHit {
            source: source.into(),
            score: 0.9,
            proposals: Vec::new(),
            reason: source.into(),
            meta: TrackMeta {
                title: Some(title.into()),
                artist: Some(artist.into()),
                album: Some("叶惠美".into()),
                duration_sec: 269,
                track_no: Some(3),
                year: Some(2003),
                source_trust: 1.0,
                album_artist: None,
                disc_no: None,
            },
            fingerprint_miss,
        }
    }

    /// 单字段提案 fixture：NFO/QQ 信任度冲突用例共用（R299-M1）。
    /// #1029：Discogs 流派只在本地为空时补；已有流派不覆盖。
    #[test]
    fn genre_proposal_fills_only_empty_local_genre() {
        let di = discogssource::DiscogsInfo {
            release_id: "dg-1".into(),
            album: "叶惠美".into(),
            artist: Some("周杰伦".into()),
            year: Some(2003),
            label: None,
            catno: None,
            cover_url: None,
            track_count: None,
            track_titles: Vec::new(),
            track_positions: Vec::new(),
            track_composers: Vec::new(),
            genres: vec!["摇滚".into()],
            images: Vec::new(),
        };
        let sources = AlbumSources {
            dg: Some(di),
            ..Default::default()
        };
        let mut ctx = TrackCtx {
            album: Some("叶惠美".into()),
            artist: Some("周杰伦".into()),
            year: Some(2003),
            ..Default::default()
        };
        let props = album_proposals_from_sources(&sources, &ctx, AlbumAlignment::Off);
        assert!(
            props.iter().any(|p| p.field == "genre" && p.to == "摇滚"),
            "空流派应给 Discogs 建议：{props:?}"
        );
        ctx.genre = Some("流行".into());
        let props = album_proposals_from_sources(&sources, &ctx, AlbumAlignment::Off);
        assert!(
            props.iter().all(|p| p.field != "genre"),
            "已有流派不得自动覆盖：{props:?}"
        );
    }

    fn proposal(field: &str, from: &str, to: &str, source: &str) -> musicbrainz::Proposal {
        musicbrainz::Proposal {
            script_only: false,
            field: field.into(),
            from: Some(from.into()),
            to: to.into(),
            source: source.into(),
            alternatives: Vec::new(),
        }
    }

    #[test]
    fn apply_all_stops_when_processed_reaches_cap() {
        // 成功、失败、noop、被门控拦下都算已处理；合计到 total 就不能再领取。
        assert!(batch_slot_available(3, 0));
        assert!(batch_slot_available(3, 2));
        assert!(!batch_slot_available(3, 3));
        assert!(!batch_slot_available(3, 4));
    }

    #[test]
    fn apply_all_with_empty_cap_claims_nothing() {
        assert!(!batch_slot_available(0, 0));
        assert!(!batch_slot_available(-1, 0));
    }

    #[test]
    fn apply_all_final_status_reflects_failed_items() {
        assert_eq!(batch_final_status(0), "done");
        assert_eq!(batch_final_status(2), "failed");
    }

    #[test]
    fn batch_item_separates_write_failure_from_noop() {
        assert_eq!(batch_item_status(true, false, false), "accepted");
        assert_eq!(
            batch_item_status(false, true, false),
            "pending",
            "被门控拦下的项留在待确认，下一批再试"
        );
        assert_eq!(
            batch_item_status(true, true, false),
            "pending",
            "部分写入（有字段被分级拦下）必须留在待确认，不能记 accepted"
        );
        assert_eq!(batch_item_status(false, false, false), "noop");
        // 写入失败绝不能与「无变化」混为 noop
        assert_eq!(batch_item_status(false, false, true), "failed");

        let ok = batch_item_payload(true, None, 123);
        assert_eq!(ok["ok"], true);
        assert_eq!(ok["accepted"], true);

        let bad = batch_item_payload(false, Some("数据库磁盘已满"), 123);
        assert_eq!(bad["ok"], false);
        assert_eq!(bad["error"], true);
        assert_eq!(bad["error_message"], "数据库磁盘已满");
        assert_eq!(
            proposal_status(&bad),
            "failed",
            "失败体必须能被 worker 识别"
        );
    }

    #[test]
    fn write_failure_keeps_original_proposals_for_retry_review() {
        let original = serde_json::json!({
            "ok": true,
            "proposals": [{"field": "title", "from": "旧", "to": "新", "source": "qq"}],
            "score": 0.87,
            "reason": "文本召回",
            "accepted": false,
            "error": false,
        })
        .to_string();

        let merged = batch_item_payload_with_error(&original, "数据库磁盘已满", 123);
        // 复核闭环：retry-failed 翻回 pending 后，原提案必须仍在 payload 里可见
        assert_eq!(merged["proposals"].as_array().map(Vec::len), Some(1));
        assert_eq!(merged["proposals"][0]["field"], "title");
        assert_eq!(merged["score"], 0.87);
        assert_eq!(merged["reason"], "文本召回");
        // 失败语义不能因为保留提案而被削弱
        assert_eq!(merged["ok"], false);
        assert_eq!(merged["accepted"], false);
        assert_eq!(merged["error"], true);
        assert_eq!(merged["error_message"], "数据库磁盘已满");
        assert_eq!(merged["at"], 123);
        assert_eq!(proposal_status(&merged), "failed");
    }

    /// 写失败时若原 payload 已损坏（非法 JSON），无法合并提案，只能退回干净的
    /// 失败体；但失败语义必须完整，否则 worker 会把该项当成 noop，退避重试失效。
    #[test]
    fn write_failure_with_corrupt_payload_still_flags_failed_for_retry() {
        let degraded = batch_item_payload_with_error("{not valid json", "数据库磁盘已满", 123);
        // 原 payload 不可解析、无法合并提案 → 退回干净的失败体，但失败语义必须完整。
        assert_eq!(degraded["ok"], false);
        assert_eq!(degraded["accepted"], false);
        assert_eq!(degraded["error"], true);
        assert_eq!(degraded["error_message"], "数据库磁盘已满");
        assert_eq!(degraded["at"], 123);
        assert_eq!(degraded["proposals"].as_array().map(Vec::len), Some(0));
        assert_eq!(
            proposal_status(&degraded),
            "failed",
            "损坏 payload 的降级体也必须能被 worker 识别为 failed，否则退避重试失效"
        );
    }

    /// F-70-3 / #183：端到端验证 api_scrape_apply_all 遇到 PatchError（写失败）
    /// 后的落库状态，以及 retry-failed → 再次 apply → accepted 的完整闭环。
    /// 既有测试只直接调用 batch_item_payload* / batch_item_status 这些 helper，
    /// 没有覆盖 handler 的后台线程 + payload 合并 + retry_count/next_retry_at 落库。
    /// 注意范围：retry-failed 只把 status 翻回 pending（不清 next_retry_at），
    /// apply_all 的待处理查询也只看 status，不检查 next_retry_at；
    /// 因此本测试只验证失败状态的持久化和重试闭环，不验证「未到期跳过」的退避行为
    /// （那属于后台 worker 的职责，改它会涉及生产代码，不在本测试范围内）。
    #[tokio::test]
    async fn apply_all_patch_error_persists_failed_state_and_recovers_via_retry_failed() {
        use crate::api_scrape_retry_failed;
        use axum::body::to_bytes;

        /// 测试局部 fake：在测试库里装一个 SQLite 触发器，让 accept_proposal
        /// 事务里的 tag_version 插入抛错（等价于 PatchError::Db：磁盘/版本链写失败）。
        /// 只在测试库里装/卸，不改生产写入闸门、ConfirmedPatch 或 append-only 语义。
        fn install_patch_error_fake(db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>) {
            let conn = db.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute_batch(
                "CREATE TRIGGER inject_patch_error BEFORE INSERT ON tag_version
                 BEGIN SELECT RAISE(ABORT, 'injected PatchError'); END;",
            )
            .unwrap();
        }

        fn remove_patch_error_fake(db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>) {
            let conn = db.lock().unwrap_or_else(|e| e.into_inner());
            let _ = conn.execute_batch("DROP TRIGGER IF EXISTS inject_patch_error;");
        }

        static HARNESS_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

        struct Harness {
            // 声明顺序与原 Harness::drop 一致：守卫先析构，st 随后释放连接。
            _dir_guard: DirGuard,
            st: AppState,
        }

        fn harness() -> Harness {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let seq = HARNESS_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            // 用系统临时目录 + pid/时间/序号，避免并行测试或多次运行复用同一路径。
            let dir = std::env::temp_dir().join(format!(
                "mt-applyall-patcherr-{}-{nanos}-{seq}",
                std::process::id()
            ));
            let dir_guard = DirGuard::install(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let db_path = dir.join("t.db");
            let conn = mt_db::open_migrated(&db_path).unwrap();
            conn.execute(
                "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/music')",
                [],
            )
            .unwrap();
            // cover_at 非空：让自动补封面守卫提前返回，测试全程离线。
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, cover_at)
                 VALUES (1, 1, 'a.mp3', 'a.mp3', 1)",
                [],
            )
            .unwrap();
            // score=1.0 过精度门槛；title 为空 → 默认 L1「只补空」放行，
            // 因此恢复后第二次 apply 确实会走到 written/accepted。
            conn.execute(
                "INSERT INTO scrape_proposal
                    (track_id, status, score, payload, retry_count, next_retry_at, fp_miss_retried, updated_at)
                 VALUES (1, 'pending', 1.0, ?1, 0, 0, 0, unixepoch())",
                params![
                    serde_json::json!({
                        "ok": false,
                        "proposals": [{"field": "title", "from": null, "to": "晴天", "source": "qq"}],
                        "score": 1.0,
                        "reason": "文本召回",
                    })
                    .to_string()
                ],
            )
            .unwrap();
            let db = std::sync::Arc::new(std::sync::Mutex::new(conn));
            let st = AppState {
                data_dir: dir.clone(),
                db_path,
                music_dir: None,
                read_only: false,
                db: db.clone(),
                auth: std::sync::Arc::new(crate::auth::Auth::new(None, None, false)),
                jobs: crate::jobs::JobHub::new(db),
                cancel: std::sync::Arc::new(
                    std::sync::Mutex::new(std::collections::HashMap::new()),
                ),
            };
            Harness {
                _dir_guard: dir_guard,
                st,
            }
        }

        async fn body_json(res: axum::response::Response) -> serde_json::Value {
            let bytes = to_bytes(res.into_body(), 1_000_000).await.unwrap();
            serde_json::from_slice(bytes.as_ref()).unwrap()
        }

        fn max_apply_job_id(db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>) -> i64 {
            let conn = db.lock().unwrap_or_else(|e| e.into_inner());
            conn.query_row(
                "SELECT COALESCE(MAX(id), 0) FROM job WHERE kind='scrape-apply'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0)
        }

        fn wait_apply_job(
            db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
            after_id: i64,
        ) -> (String, String) {
            for _ in 0..500 {
                let got: Option<(String, String)> = {
                    let conn = db.lock().unwrap_or_else(|e| e.into_inner());
                    conn.query_row(
                        "SELECT status, COALESCE(error,'') FROM job
                         WHERE kind='scrape-apply' AND id > ?1 ORDER BY id DESC LIMIT 1",
                        params![after_id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .ok()
                };
                if let Some((status, error)) = got
                    && status != "running"
                {
                    return (status, error);
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            panic!("scrape-apply 任务 10 秒内未写终态");
        }

        fn proposal_row(
            db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
        ) -> (String, String, i64, i64) {
            let conn = db.lock().unwrap_or_else(|e| e.into_inner());
            conn.query_row(
                "SELECT status, payload, retry_count, next_retry_at
                 FROM scrape_proposal WHERE track_id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap()
        }

        // 环境隔离必须在第一个 apply_all 之前装好：后台线程在 spawn 时读环境变量。
        let _no_workers = NoWorkersGuard::install().await;
        let h = harness();
        install_patch_error_fake(&h.st.db);

        // —— 第一次 apply：注入写失败 ——
        let before = max_apply_job_id(&h.st.db);
        let res = api_scrape_apply_all(State(h.st.clone())).await;
        assert_eq!(body_json(res).await["queued"], 1);
        let (job_status, job_error) = wait_apply_job(&h.st.db, before);
        assert_eq!(job_status, "failed", "写失败不能谎报 done：{job_error}");
        let (status, payload, retry_count, next_retry_at) = proposal_row(&h.st.db);
        assert_eq!(status, "failed", "写入失败必须落 failed 供退避重试");
        let p: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(p["error"], true);
        assert!(
            p["error_message"]
                .as_str()
                .is_some_and(|m| m.contains("injected PatchError")),
            "error_message 应保留可读写失败原因: {p}"
        );
        assert_eq!(
            p["proposals"][0]["to"], "晴天",
            "失败不能清空原提案，否则 retry-failed 后无字段可写"
        );
        assert_eq!(p["proposals"][0]["field"], "title");
        assert_eq!(p["reason"], "文本召回");
        assert!(retry_count >= 1, "写失败必须递增 retry_count");
        // 仅证明退避信息已落库；apply_all 不按 next_retry_at 过滤，
        // 「未到期跳过」由后台 worker 负责，本端到端测试不覆盖该行为。
        assert!(next_retry_at > 0, "写失败必须持久化 next_retry_at");

        // —— retry-failed：只翻状态，不重建 payload ——
        let res = api_scrape_retry_failed(State(h.st.clone())).await;
        assert_eq!(body_json(res).await["requeued"], 1);
        let (status, payload, _, _) = proposal_row(&h.st.db);
        assert_eq!(status, "pending");
        let p: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(p["proposals"][0]["to"], "晴天", "retry-failed 不得丢原提案");

        // —— 故障排除后再次 apply：accepted ——
        remove_patch_error_fake(&h.st.db);
        let before = max_apply_job_id(&h.st.db);
        let res = api_scrape_apply_all(State(h.st.clone())).await;
        assert_eq!(body_json(res).await["queued"], 1);
        let (job_status, job_error) = wait_apply_job(&h.st.db, before);
        assert_eq!(job_status, "done", "恢复后应正常完成：{job_error}");
        let (status, _, _, _) = proposal_row(&h.st.db);
        assert_eq!(status, "accepted", "重试成功后必须落 accepted");
        let title: String =
            h.st.db
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .query_row("SELECT title FROM tag WHERE track_id=1", [], |r| r.get(0))
                .unwrap();
        assert_eq!(title, "晴天", "accepted 的值必须真的写进 tag 表");
        // 目录清理交给 DirGuard::drop 的有界重试，不再在这里固定 sleep 赌后台收尾。
    }

    /// #106 AC2（取消）：批量接受中途取消后必须**立刻**停止领取剩余曲目 ——
    /// 终态进度不得超过「取消生效时进度 + 1 个在飞项」；剩余提案保持 pending，
    /// 不再写 tag / tag_version。取消走真实 HTTP handler
    /// （job_cancel → JobHub::cancel → 未注册任务落库），与任务中心按钮同一路径。
    #[tokio::test]
    async fn apply_all_cancel_mid_batch_stops_remaining_and_keeps_counts_consistent() {
        use crate::routes::jobs::job_cancel;
        use axum::body::to_bytes;
        use axum::extract::Path as AxumPath;

        // 20 首：取消若失效会跑到 20，与「取消前进度 + 1」的上界有足够区分度。
        let tracks: Vec<(i64, f64)> = (1..=20)
            .map(|id| (id, 1.0 - (id - 1) as f64 * 0.001))
            .collect();
        let fx = apply_fixture("cancel", &tracks).await;
        let res = api_scrape_apply_all(State(fx.st.clone())).await;
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 1_000_000).await.unwrap()).unwrap();
        assert_eq!(body["queued"], 20, "夹具 20 首都应进本批：{body}");

        let (job_id, _, _) = wait_new_apply_job(&fx.st.db);
        wait_until(
            || latest_apply_job(&fx.st.db).is_some_and(|j| j.1 == "running" && j.2 >= 1),
            "第一首处理完成（progress ≥ 1）",
        );
        // 快照取在 handler **返回之后**：写状态本身也要花时间，等待期间 worker
        // 可以合法多收尾一个已领取项；提前取会把「at+1」压成「at+2」造成假红。
        // 上界仍是「取消生效时进度 + 1 个在飞项」。
        let code = job_cancel(State(fx.st.clone()), AxumPath(job_id as i32)).await;
        assert_eq!(code, StatusCode::NO_CONTENT);
        let progress_at_cancel = latest_apply_job(&fx.st.db).unwrap().2;

        let (status, progress, total, _error) =
            wait_apply_job_terminal(&fx.st.db, job_id, &["cancelled", "done", "failed"]);
        assert_eq!(
            status, "cancelled",
            "取消是用户显式动作，终态不能被后台收尾改写成 done/failed"
        );
        assert_eq!(total, 20, "取消不改本批预算 total");
        assert!(
            progress <= progress_at_cancel + 1,
            "取消后不得继续领取剩余曲目：取消时={progress_at_cancel}，终态={progress}/{total}"
        );
        assert!(progress < total, "取消不得跑完整批");

        let statuses = proposal_statuses(&fx.st.db);
        let accepted = statuses.iter().filter(|(_, s)| s == "accepted").count() as i64;
        let pending = statuses.iter().filter(|(_, s)| s == "pending").count() as i64;
        let failed = statuses.iter().filter(|(_, s)| s == "failed").count() as i64;
        assert_eq!(
            accepted, progress,
            "进度必须等于已接受数（不能把取消算成处理）"
        );
        assert_eq!(pending, total - progress, "剩余曲目必须原样待在 pending");
        assert_eq!(failed, 0, "正常写入路径不该出现 failed");
        assert_eq!(
            proposal_status_count(&fx.st.db, "applying"),
            0,
            "终态不得留下 applying 悬挂行"
        );
        assert_eq!(
            proposal_status_count(&fx.st.db, "noop"),
            0,
            "title 补空都应 accepted；出现 noop 说明写入没发生"
        );
        for (track_id, st) in &statuses {
            if st == "pending" {
                assert_eq!(
                    tag_version_count(&fx.st.db, *track_id),
                    0,
                    "取消后曲目 {track_id} 不得产生任何版本写入"
                );
                assert!(
                    tag_title(&fx.st.db, *track_id).is_none(),
                    "取消后曲目 {track_id} 不得写 tag"
                );
            }
        }
    }

    /// #106 AC2（暂停）：暂停在「项与项之间」生效 —— 在飞项可收尾，但不得再
    /// 领取下一项；暂停期间状态与进度必须冻结，剩余项原样 pending。
    ///
    /// 范围边界：本用例只锁定「暂停期间不再领取下一项、不留 applying 悬挂行」。
    /// **resume 续跑**（暂停 = 线程原地等待、恢复后继续处理剩余项）由
    /// `apply_all_pause_then_resume_finishes_remaining_without_redoing` 覆盖（#418 已修）；
    /// 通用任务控制的 resume 语义由 `jobs::tests::pause_stops_progress_and_resume_continues`
    /// 与 `tests::job_tick_follows_status_lifecycle` 锁定。
    #[tokio::test]
    async fn apply_all_pause_mid_batch_halts_without_touching_remaining_items() {
        use crate::routes::jobs::job_pause;
        use axum::body::to_bytes;
        use axum::extract::Path as AxumPath;

        let fx = apply_fixture(
            "pause",
            &[
                (1, 1.0),
                (2, 0.99),
                (3, 0.98),
                (4, 0.97),
                (5, 0.96),
                (6, 0.95),
            ],
        )
        .await;
        let res = api_scrape_apply_all(State(fx.st.clone())).await;
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 1_000_000).await.unwrap()).unwrap();
        assert_eq!(body["queued"], 6, "夹具 6 首都应进本批：{body}");

        let (job_id, _, _) = wait_new_apply_job(&fx.st.db);
        wait_until(
            || latest_apply_job(&fx.st.db).is_some_and(|j| j.1 == "running" && j.2 >= 1),
            "第一首处理完成（progress ≥ 1）",
        );
        let code = job_pause(State(fx.st.clone()), AxumPath(job_id as i32)).await;
        assert_eq!(code, StatusCode::NO_CONTENT);
        // 与取消用例同理：快照取在 handler 返回之后，写状态期间的在飞项不算违规。
        let progress_at_pause = latest_apply_job(&fx.st.db).unwrap().2;
        let (status, progress, total, _) =
            wait_apply_job_terminal(&fx.st.db, job_id, &["paused", "done", "failed"]);
        assert_eq!(status, "paused", "暂停后作业必须停在 paused");
        assert!(
            progress <= progress_at_pause + 1,
            "暂停后不得继续领取剩余曲目：暂停时={progress_at_pause}，终态={progress}/{total}"
        );
        assert!(progress < total, "暂停后不得跑完整批：{progress}/{total}");

        let frozen = proposal_statuses(&fx.st.db);
        let accepted = frozen.iter().filter(|(_, s)| s == "accepted").count() as i64;
        let pending = frozen.iter().filter(|(_, s)| s == "pending").count() as i64;
        assert_eq!(accepted, progress, "进度必须等于已接受数");
        assert_eq!(pending, total - progress, "剩余曲目必须原样待在 pending");
        assert_eq!(
            proposal_status_count(&fx.st.db, "applying"),
            0,
            "暂停冻结时不得留下 applying 悬挂行"
        );
        assert_eq!(
            proposal_status_count(&fx.st.db, "noop"),
            0,
            "title 补空都应 accepted；出现 noop 说明写入没发生"
        );
        for (track_id, st) in &frozen {
            if st == "pending" {
                assert_eq!(
                    tag_version_count(&fx.st.db, *track_id),
                    0,
                    "暂停后曲目 {track_id} 不得产生任何版本写入"
                );
            }
        }
    }

    /// #418（scrape-apply）：暂停后线程不得退出；resume 后剩余 pending 必须
    /// 处理完，进度不倒退，已完成项不重做。既有暂停用例只断言「暂停时冻结」，
    /// 这里补上恢复续跑这条真实用户路径。
    #[tokio::test]
    async fn apply_all_pause_then_resume_finishes_remaining_without_redoing() {
        use crate::routes::jobs::{job_pause, job_resume};
        use axum::body::to_bytes;
        use axum::extract::Path as AxumPath;

        let tracks: Vec<(i64, f64)> = (1..=6)
            .map(|id| (id, 1.0 - (id - 1) as f64 * 0.01))
            .collect();
        let fx = apply_fixture("resume", &tracks).await;
        let res = api_scrape_apply_all(State(fx.st.clone())).await;
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 1_000_000).await.unwrap()).unwrap();
        assert_eq!(body["queued"], 6, "夹具 6 首都应进本批：{body}");

        let (job_id, _, _) = wait_new_apply_job(&fx.st.db);
        wait_until(
            || latest_apply_job(&fx.st.db).is_some_and(|j| j.1 == "running" && j.2 >= 1),
            "第一首处理完成（progress ≥ 1）",
        );
        let code = job_pause(State(fx.st.clone()), AxumPath(job_id as i32)).await;
        assert_eq!(code, StatusCode::NO_CONTENT);
        let (status, progress_at_pause, total, _) =
            wait_apply_job_terminal(&fx.st.db, job_id, &["paused", "done", "failed"]);
        assert_eq!(status, "paused", "暂停后作业必须停在 paused");
        assert!(
            progress_at_pause < total,
            "暂停必须发生在整批跑完之前：{progress_at_pause}/{total}"
        );

        // 观察窗：暂停期间线程若已退出/继续跑，进度或状态会在这里变化。
        std::thread::sleep(std::time::Duration::from_millis(500));
        let (_, status, progress, _, _) = latest_apply_job(&fx.st.db).unwrap();
        assert_eq!(status, "paused", "暂停期间状态必须冻结");
        assert_eq!(progress, progress_at_pause, "暂停期间进度必须冻结");

        let code = job_resume(State(fx.st.clone()), AxumPath(job_id as i32)).await;
        assert_eq!(code, StatusCode::NO_CONTENT);
        let (final_status, final_progress, final_total, error) =
            wait_apply_job_terminal(&fx.st.db, job_id, &["done", "failed"]);
        assert_eq!(final_status, "done", "恢复后应正常跑完：{error}");
        assert_eq!(
            (final_progress, final_total),
            (total, total),
            "恢复后剩余项必须全部处理完"
        );
        assert!(
            final_progress >= progress_at_pause,
            "进度不得倒退：暂停时={progress_at_pause}，终态={final_progress}"
        );

        let statuses = proposal_statuses(&fx.st.db);
        assert_eq!(
            statuses.iter().filter(|(_, s)| s == "accepted").count() as i64,
            total,
            "恢复后所有曲目都应 accepted：{statuses:?}"
        );
        assert_eq!(proposal_status_count(&fx.st.db, "pending"), 0);
        assert_eq!(proposal_status_count(&fx.st.db, "applying"), 0);
        for track_id in 1..=total {
            assert_eq!(
                tag_version_count(&fx.st.db, track_id),
                1,
                "曲目 {track_id} 只应写一条版本（恢复不得重做已完成项）"
            );
            assert_eq!(
                tag_title(&fx.st.db, track_id),
                Some(format!("t{track_id}-title")),
                "曲目 {track_id} 的标签必须真的写入"
            );
        }
    }

    /// #418（scrape-recheck）：暂停后线程不得退出；恢复后剩余项要全部跑完，
    /// 已完成项不重做。假 propose 在第一首阻塞，保证暂停发生在「第一首在飞、
    /// 后面还有两项」的确定时点，不靠网络/时序碰运气。
    #[test]
    fn recheck_pause_then_resume_processes_remaining_without_rework() {
        use std::sync::mpsc;
        use std::time::Duration;

        let (db, job_id, todo) = recheck_fixture();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let worker_calls = calls.clone();
        let worker_db = db.clone();
        let handle = std::thread::spawn(move || {
            run_recheck_worker(
                worker_db,
                job_id,
                todo,
                0.85,
                900, // 繁忙等待预算：非繁忙路径用不到
                move |conn, track_id, _min_score, _force| {
                    worker_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if track_id == 1 {
                        started_tx.send(()).unwrap();
                        // 模拟用户在 propose（在飞项）期间点暂停：worker 此时持有
                        // DB 锁，测试线程拿不到锁，必须在注入的 propose 里改状态。
                        conn.execute(
                            "UPDATE job SET status='paused', updated_at=unixepoch() WHERE id=?1",
                            params![job_id],
                        )
                        .unwrap();
                        release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                    }
                    Ok(fake_recheck_outcome(track_id))
                },
            );
        });

        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("第一首应进入 propose");
        release_tx.send(()).unwrap();
        wait_until(
            || recheck_job_state(&db, job_id) == ("paused".to_string(), 1, 3),
            "第一首完成且作业停在 paused",
        );
        // 观察窗：暂停期间进度不得继续前进（防线程已经悄悄跑完造成假绿）。
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(
            recheck_job_state(&db, job_id),
            ("paused".to_string(), 1, 3),
            "暂停期间进度必须冻结"
        );

        set_job_status(&db, job_id, "running");
        wait_until(
            || recheck_job_state(&db, job_id) == ("done".to_string(), 3, 3),
            "恢复后剩余两项应跑完并收尾为 done",
        );
        handle.join().unwrap();
        assert_eq!(proposal_status_count(&db, "pending"), 3);
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            3,
            "每首必须恰好 propose 一次：已完成项不得重做，也不得漏项"
        );
    }

    /// M1（#418 残留）：暂停恰好落在最后一项时，队列已跑空，收尾必须写 done；
    /// 若仍保留 paused，`/resume` 只把状态改回 running，线程已退出 → 永久卡住。
    ///
    /// 变异自证：把收尾 CASE 改回 `WHEN status IN ('paused','cancelled') THEN status`，
    /// 本用例立刻红（终态变成 running 孤儿）。
    #[test]
    fn recheck_pause_on_last_item_finishes_done_not_orphan_running() {
        use std::sync::mpsc;
        use std::time::Duration;

        let (db, job_id, todo) = recheck_fixture();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let worker_calls = calls.clone();
        let worker_db = db.clone();
        let handle = std::thread::spawn(move || {
            run_recheck_worker(
                worker_db,
                job_id,
                todo,
                0.85,
                900, // 繁忙等待预算：非繁忙路径用不到
                move |conn, track_id, _min_score, _force| {
                    worker_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if track_id == 3 {
                        started_tx.send(()).unwrap();
                        // 最后一项在飞时暂停：收尾时 remaining 必须为 0。
                        conn.execute(
                            "UPDATE job SET status='paused', updated_at=unixepoch() WHERE id=?1",
                            params![job_id],
                        )
                        .unwrap();
                        release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                    }
                    Ok(fake_recheck_outcome(track_id))
                },
            );
        });

        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("最后一项应进入 propose");
        release_tx.send(()).unwrap();
        handle.join().unwrap();

        let mut state = recheck_job_state(&db, job_id);
        if state.0 == "paused" {
            // 模拟用户看到 paused 后点「恢复」：真实 API 只改状态，
            // 没有线程会再回来收尾（评审实测的 running 孤儿）。
            crate::jobs::JobHub::new(db.clone()).resume(job_id as i32);
            std::thread::sleep(Duration::from_millis(300));
            state = recheck_job_state(&db, job_id);
        }
        assert_eq!(
            state,
            ("done".to_string(), 3, 3),
            "最后一项暂停时队列已空，必须直接 done，不能留下 paused/running 孤儿"
        );
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            3,
            "最后一项只应处理一次"
        );
    }

    /// #419（scrape-recheck）：取消后在收尾 SQL 处必须保留 cancelled，
    /// 不能被改写成 done；观察窗内终态稳定，剩余项不再处理。
    #[test]
    fn recheck_cancel_terminal_survives_observation_window() {
        use std::sync::mpsc;
        use std::time::Duration;

        let (db, job_id, todo) = recheck_fixture();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker_db = db.clone();
        let handle = std::thread::spawn(move || {
            run_recheck_worker(
                worker_db,
                job_id,
                todo,
                0.85,
                900, // 繁忙等待预算：非繁忙路径用不到
                move |conn, track_id, _min_score, _force| {
                    if track_id == 1 {
                        started_tx.send(()).unwrap();
                        // 取消同样发生在第一首在飞期间；worker 持有 DB 锁，由注入的
                        // propose 直接落库，精确复现「取消后收尾 SQL 覆盖终态」。
                        conn.execute(
                            "UPDATE job SET status='cancelled', updated_at=unixepoch() WHERE id=?1",
                            params![job_id],
                        )
                        .unwrap();
                        release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                    }
                    Ok(fake_recheck_outcome(track_id))
                },
            );
        });

        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("第一首应进入 propose");
        release_tx.send(()).unwrap();
        handle.join().unwrap();

        assert_eq!(
            recheck_job_state(&db, job_id).0,
            "cancelled",
            "取消是用户显式动作，收尾 SQL 不得把终态改写成 done"
        );
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(
            recheck_job_state(&db, job_id).0,
            "cancelled",
            "观察窗内终态必须稳定为 cancelled"
        );
        assert_eq!(
            recheck_job_state(&db, job_id),
            ("cancelled".to_string(), 1, 3),
            "取消后不得继续处理剩余曲目"
        );
        assert_eq!(proposal_status_count(&db, "pending"), 1);
    }

    /// R2：源繁忙（MB 5xx）超预算 → 收尾必须是 **failed**，不是 paused。
    ///
    /// 队列非空时若写成 paused，用户点「恢复」只会把状态改回 running，而线程
    /// 已退出 → 作业永久卡住（R2）。failed 是非 resume 态：界面不会给出恢复
    /// 入口（`canResumeJob` 对 failed 为 false），与 error 文案「请稍后重新运行
    /// 本任务」一致——繁忙 = 本轮失败、需要重新发起。
    ///
    /// 变异自证：把 busy 分支改回写 'paused'，本用例立刻红。
    #[test]
    fn recheck_busy_timeout_finishes_failed_not_resumable_paused() {
        let (db, job_id, todo) = recheck_fixture();
        let worker_db = db.clone();
        let handle = std::thread::spawn(move || {
            run_recheck_worker(
                worker_db,
                job_id,
                todo,
                0.85,
                0, // 预算 0 秒：立刻判定 GiveUp（繁忙超预算）
                |_conn, _track_id, _min_score, _force| {
                    Err("MusicBrainz 繁忙（服务端 5xx），请稍后重试".to_string())
                },
            );
        });
        handle.join().unwrap();

        let (status, progress, total) = recheck_job_state(&db, job_id);
        assert_eq!(
            status, "failed",
            "繁忙超时必须收尾成 failed（不可 resume 的终态）"
        );
        assert_ne!(status, "paused", "不能写成 paused：能点恢复却没有线程续跑");
        assert_ne!(status, "running", "不能停在 running：没有线程会再推进它");
        let error: String = db
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .query_row(
                "SELECT COALESCE(error, '') FROM job WHERE id=?1",
                params![job_id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            error.contains("稍后重新运行本任务"),
            "error 应提示「稍后重新运行本任务」：{error}"
        );
        // 繁忙的那一首保持 pending，等用户重新运行本任务
        assert_eq!(proposal_status_count(&db, "pending"), 1);
        assert_eq!((progress, total), (1, 3));
    }

    /// R-new：繁忙退避 + 暂停 → 终态必须是 **failed**。
    ///
    /// busy 分支必然退出线程；若仍保留 paused，UI 会给「恢复」入口，却没有
    /// 任何线程会续跑 → resume 只改状态 → 永久 running 孤儿（与 R2 同一口径）。
    /// `canResumeJob(failed) = false`，因此界面不会给出恢复入口。
    ///
    /// 变异自证：把 busy 分支改回写 'paused'（或把 'paused' 移出 failed 白名单），
    /// 本用例立刻红。
    #[test]
    fn recheck_busy_with_pause_finishes_failed_not_resumable_paused() {
        let (db, job_id, todo) = recheck_fixture();
        let worker_db = db.clone();
        let handle = std::thread::spawn(move || {
            run_recheck_worker(
                worker_db,
                job_id,
                todo,
                0.85,
                0, // 预算 0 秒：立即判定 GiveUp（繁忙超预算）
                |conn, _track_id, _min_score, _force| {
                    // 在飞项期间用户点了暂停，随后源仍繁忙 → 走 busy 分支收尾。
                    conn.execute(
                        "UPDATE job SET status='paused', updated_at=unixepoch() WHERE id=?1",
                        params![job_id],
                    )
                    .unwrap();
                    Err("MusicBrainz 繁忙（服务端 5xx），请稍后重试".to_string())
                },
            );
        });
        handle.join().unwrap();

        let (status, progress, total) = recheck_job_state(&db, job_id);
        assert_eq!(
            status, "failed",
            "busy + 暂停必须收尾成 failed（既不是 paused 也不是 running）"
        );
        assert_ne!(status, "paused", "不能写 paused：能点恢复却没有线程续跑");
        assert_ne!(status, "running", "不能停在 running：没有线程会再推进它");
        assert_eq!((progress, total), (1, 3));
    }

    /// N2：收尾 CASE 只改写白名单里的状态，未知状态原样保留。
    ///
    /// 变异自证：把 `ELSE status` 改成 `ELSE 'done'`（繁忙分支同样），本用例
    /// 立刻红。
    #[test]
    fn recheck_finish_keeps_unknown_status_untouched() {
        let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
        conn.execute(
            "INSERT INTO job (kind, status, progress, total, heartbeat_at)
             VALUES ('scrape-recheck', 'weird-status', 0, 1, unixepoch())",
            [],
        )
        .unwrap();
        let job_id = conn.last_insert_rowid();
        let status_of = |conn: &rusqlite::Connection| -> String {
            conn.query_row("SELECT status FROM job WHERE id=?1", params![job_id], |r| {
                r.get(0)
            })
            .unwrap()
        };

        finish_recheck_job(&conn, job_id, 0, false, 0).unwrap();
        assert_eq!(
            status_of(&conn),
            "weird-status",
            "非繁忙收尾不得改写未知状态"
        );
        finish_recheck_job(&conn, job_id, 0, true, 0).unwrap();
        assert_eq!(
            status_of(&conn),
            "weird-status",
            "繁忙收尾同样只改写白名单里的状态"
        );
    }

    /// `after_tick` 真值表：running 才处理当前曲目，paused 必须回 tick 等恢复，
    /// 其余状态一律结束整批。
    ///
    /// 变异自证：把 `"paused"` 的映射改成 `AfterTick::Stop`（MU1）或
    /// `AfterTick::Proceed`（MU2），本用例必须红。修复前这两种变异跑全量
    /// 482 用例仍全绿，说明 paused 分支没有用例可区分（`paused-arm-unreachable`）。
    #[test]
    fn after_tick_maps_running_paused_and_terminal_states() {
        assert_eq!(after_tick("running"), AfterTick::Proceed);
        assert_eq!(after_tick("paused"), AfterTick::Repoll);
        for status in ["done", "failed", "cancelled", ""] {
            assert_eq!(
                after_tick(status),
                AfterTick::Stop,
                "{status:?} 不是 running/paused，必须结束整批"
            );
        }
    }

    /// 决策→控制转移真值表（recheck）：paused 必须 Continue 回 tick，
    /// running 必须 Break 出内层循环处理当前曲目，终态必须 BreakItems 收整批。
    /// 变异自证：把 `recheck_flow` 的 Repoll 改成 Break、Stop 改成 Break/Continue、
    /// Proceed 改成 Continue/Noop，本用例都必须红。
    #[test]
    fn after_tick_recheck_flow_truth_table() {
        let cases = [
            ("running", AfterTickFlow::Break),
            ("paused", AfterTickFlow::Continue),
            ("done", AfterTickFlow::BreakItems),
            ("failed", AfterTickFlow::BreakItems),
            ("cancelled", AfterTickFlow::BreakItems),
            ("", AfterTickFlow::BreakItems),
        ];
        for (status, expected) in cases {
            assert_eq!(
                recheck_flow(after_tick(status)),
                expected,
                "recheck 决策错：status={status:?}"
            );
        }
    }

    /// 决策→控制转移真值表（apply）：paused 必须 Continue 回 tick，
    /// running 必须 Noop 继续往下处理，终态必须 Break 退出 worker。
    /// 变异自证：把 `apply_flow` 的 Repoll 改成 Noop/Break、Stop 改成 Continue、
    /// Proceed 改成 Break/Continue，本用例都必须红。
    #[test]
    fn after_tick_apply_flow_truth_table() {
        let cases = [
            ("running", AfterTickFlow::Noop),
            ("paused", AfterTickFlow::Continue),
            ("done", AfterTickFlow::Break),
            ("failed", AfterTickFlow::Break),
            ("cancelled", AfterTickFlow::Break),
            ("", AfterTickFlow::Break),
        ];
        for (status, expected) in cases {
            assert_eq!(
                apply_flow(after_tick(status)),
                expected,
                "apply 决策错：status={status:?}"
            );
        }
    }

    /// tick 之后读 job 状态失败必须回退到 running：两处 worker 都走这个口径，
    /// 直接喂 Err 覆盖原先零覆盖的 fallback 分支；正常读取不得被改写。
    #[test]
    fn after_tick_status_read_failure_falls_back_to_running() {
        assert_eq!(
            status_after_tick(|| Err(rusqlite::Error::QueryReturnedNoRows)),
            "running"
        );
        assert_eq!(
            status_after_tick(|| Ok("paused".to_string())),
            "paused",
            "正常读到的状态必须原样返回"
        );
        assert_eq!(
            status_after_tick(|| Ok("cancelled".to_string())),
            "cancelled",
            "终态同样不能回退"
        );
    }

    /// #106 AC2（失败隔离）：单曲写入失败只标记该曲 failed，不得终止整批；
    /// 其余曲目照常 accepted 并真的写库，job 终态 failed、失败计数进 error。
    /// 注入方式与既有 `apply_all_patch_error_*` 一致：只在测试库装触发器。
    /// 端到端钉住「提案分差 → 覆盖闸」的生产接线：
    /// 低分差的覆盖不许写、必须留待确认；分差够的照写；混合字段部分写入也要留待确认。
    ///
    /// 这条用例的意义在于它跑的是真实 `api_scrape_apply_all` 链路：
    /// 把 `proposal_margin(&value)` 换成 `None` 时，第 1 首会被直接覆盖成新标题、
    /// 状态从 pending 变 accepted，本用例立刻红。
    #[tokio::test]
    async fn apply_all_margin_gate_keeps_low_margin_overwrite_pending() {
        use axum::body::to_bytes;

        let fx = apply_fixture("margin-gate", &[(1, 0.99), (2, 0.99), (3, 0.99)]).await;
        {
            let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
            // 覆盖场景需要 L2（L1 只补空，原因会是 policy:L1_fill_only）
            conn.execute(
                "INSERT INTO preference (key, value) VALUES ('automation_level','2')
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [],
            )
            .unwrap();
            for id in [1_i64, 2, 3] {
                conn.execute(
                    "INSERT INTO tag (track_id, title, extras_json) VALUES (?1, ?2, '{}')",
                    params![id, format!("旧标题{id}")],
                )
                .unwrap();
            }
            let set_payload = |track_id: i64, payload: serde_json::Value| {
                conn.execute(
                    "UPDATE scrape_proposal SET payload=?2 WHERE track_id=?1",
                    params![track_id, payload.to_string()],
                )
                .unwrap();
            };
            // 1：只覆盖已有标题，分差 0.03 → 应被拦下
            set_payload(
                1,
                serde_json::json!({
                    "margin": 0.03,
                    "top_score": 0.99,
                    "proposals": [{"field": "title", "from": "旧标题1", "to": "新标题1"}],
                }),
            );
            // 2：同样的覆盖，分差 0.50 → 应写入
            set_payload(
                2,
                serde_json::json!({
                    "margin": 0.50,
                    "proposals": [{"field": "title", "from": "旧标题2", "to": "新标题2"}],
                }),
            );
            // 3：混合字段——album 为空（可填），title 已有值且分差 0.03（不许覆盖）
            set_payload(
                3,
                serde_json::json!({
                    "margin": 0.03,
                    "proposals": [
                        {"field": "album", "from": null, "to": "新专辑3"},
                        {"field": "title", "from": "旧标题3", "to": "新标题3"},
                    ],
                }),
            );
        }

        let res = api_scrape_apply_all(State(fx.st.clone())).await;
        // 必读响应体：不读的话后台任务的 panic/早退不会被发现
        let _ = to_bytes(res.into_body(), 1_000_000).await.unwrap();
        let (job_id, _, _) = wait_new_apply_job(&fx.st.db);
        let (status, progress, total, error) =
            wait_apply_job_terminal(&fx.st.db, job_id, &["failed", "done"]);
        assert_eq!(status, "done", "没有写入失败：{error}");
        assert_eq!((progress, total), (3, 3), "三首都应处理");

        let statuses = proposal_statuses(&fx.st.db);
        let status_of = |track_id: i64| {
            statuses
                .iter()
                .find(|(id, _)| *id == track_id)
                .map(|(_, s)| s.as_str())
                .unwrap_or("<missing>")
        };
        assert_eq!(
            status_of(1),
            "pending",
            "分差不足的覆盖不许写，必须留在待确认：{statuses:?}"
        );
        assert_eq!(status_of(2), "accepted", "分差够的覆盖应写入：{statuses:?}");
        assert_eq!(
            status_of(3),
            "pending",
            "部分写入（title 被拦）也要留在待确认，不能记 accepted：{statuses:?}"
        );

        let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
        let field = |track_id: i64, col: &str| -> String {
            conn.query_row(
                &format!("SELECT coalesce({col},'') FROM tag WHERE track_id=?1"),
                params![track_id],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(field(1, "title"), "旧标题1", "分差不足时库值不得被覆盖");
        assert_eq!(field(2, "title"), "新标题2", "分差足够时应写入");
        assert_eq!(field(3, "album"), "新专辑3", "空字段照写，不受分差影响");
        assert_eq!(field(3, "title"), "旧标题3", "已有值仍不许被低分差覆盖");
    }

    /// #813（父单 #790）：部分写入后 payload 必须**收窄成仍待处理的字段**。
    ///
    /// 症状（用户看得见）：点「全部接受」后，被分差闸拦下的字段是对的（留待确认），
    /// 但同一条记录里**已经写进库**的字段也跟着留在待确认里——复核页把它们的旧值
    /// 当待处理再列一遍，用户以为还有事没做完，实际再点一次只是 no-op。
    ///
    /// 观察点是真实链路：`api_scrape_apply_all` 写库 → `/api/scrape/proposals` 取队列。
    /// 第 1 首 title 被分差拦下、artist 写成功 ⇒ 该行仍 `pending`，但 proposals 里
    /// **只剩 title**；第 2 首两列都写成功 ⇒ `accepted`，payload 与写入前**逐字相同**
    /// （历史展示口径不回退）。
    ///
    /// 把收窄那一步去掉，第一条断言立刻红；把它挪进 accepted 分支，第二条立刻红。
    #[tokio::test]
    async fn apply_all_partial_write_narrows_payload_to_pending_fields() {
        use axum::body::to_bytes;

        let fx = apply_fixture("payload-narrow", &[(1, 0.99), (2, 0.99)]).await;
        let accepted_before: String;
        {
            let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
            // 覆盖已有值需要 L2（L1 只补空，原因会是 policy:L1_fill_only）
            conn.execute(
                "INSERT INTO preference (key, value) VALUES ('automation_level','2')
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [],
            )
            .unwrap();
            // 第 1 首：title 已有值且分差 0.03 → 被拦；artist 为空 → 可写（部分写入）
            conn.execute(
                "INSERT INTO tag (track_id, title, extras_json) VALUES (1, '旧标题1', '{}')",
                [],
            )
            .unwrap();
            conn.execute(
                "UPDATE scrape_proposal SET payload=?2 WHERE track_id=1",
                params![
                    1_i64,
                    serde_json::json!({
                        "margin": 0.03,
                        "proposals": [
                            {"field": "title", "from": "旧标题1", "to": "新标题1"},
                            {"field": "artist", "from": null, "to": "新艺术家1"},
                        ],
                    })
                    .to_string()
                ],
            )
            .unwrap();
            // 第 2 首：两列都为空、分差够 → 全部写成功（payload 必须原样留着）
            conn.execute(
                "UPDATE scrape_proposal SET payload=?2 WHERE track_id=2",
                params![
                    2_i64,
                    serde_json::json!({
                        "margin": 0.50,
                        "proposals": [
                            {"field": "title", "from": null, "to": "新标题2"},
                            {"field": "artist", "from": null, "to": "新艺术家2"},
                        ],
                    })
                    .to_string()
                ],
            )
            .unwrap();
            accepted_before = conn
                .query_row(
                    "SELECT payload FROM scrape_proposal WHERE track_id=2",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
        }

        let res = api_scrape_apply_all(State(fx.st.clone())).await;
        // 必读响应体：不读的话后台任务的 panic/早退不会被发现
        let _ = to_bytes(res.into_body(), 1_000_000).await.unwrap();
        let (job_id, _, _) = wait_new_apply_job(&fx.st.db);
        let (status, progress, total, error) =
            wait_apply_job_terminal(&fx.st.db, job_id, &["failed", "done"]);
        assert_eq!(status, "done", "没有写入失败：{error}");
        assert_eq!((progress, total), (2, 2), "两首都应处理");

        let statuses = proposal_statuses(&fx.st.db);
        let status_of = |track_id: i64| {
            statuses
                .iter()
                .find(|(id, _)| *id == track_id)
                .map(|(_, s)| s.as_str())
                .unwrap_or("<missing>")
        };
        assert_eq!(
            status_of(1),
            "pending",
            "被拦下的字段要留在待确认：{statuses:?}"
        );
        assert_eq!(
            status_of(2),
            "accepted",
            "全部写成功应记 accepted：{statuses:?}"
        );

        // 写入真的发生了（否则「收窄」测的是空集合）
        let (title1, artist1) = {
            let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
            let get = |col: &str| -> String {
                conn.query_row(
                    &format!("SELECT coalesce({col},'') FROM tag WHERE track_id=1"),
                    [],
                    |r| r.get(0),
                )
                .unwrap_or_default()
            };
            (get("title"), get("artist"))
        };
        assert_eq!(title1, "旧标题1", "低分差覆盖不得写库");
        assert_eq!(artist1, "新艺术家1", "可分差的字段应写进去");

        // ① 复核队列这一行只剩 title（已生效的 artist 不再以「待确认」出现）
        let res = api_scrape_proposals(
            State(fx.st.clone()),
            Query(ProposalsQuery {
                limit: Some(50),
                offset: None,
                track_id: Some(1),
                group_by: None,
            }),
        )
        .await;
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 1_000_000).await.unwrap()).unwrap();
        let fields: Vec<String> = body["items"][0]["proposals"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|p| p["field"].as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(
            fields,
            vec!["title".to_string()],
            "已写生效的 artist 必须从待确认提案里剔除：{body}"
        );
        assert_eq!(
            body["items"][0]["margin"], 0.03,
            "收窄只换 proposals，候选分差要原样留着（下一轮覆盖闸靠它）"
        );

        // ② 全部写成功的行：payload 与写入前逐字相同
        let accepted_after: String = {
            let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
            conn.query_row(
                "SELECT payload FROM scrape_proposal WHERE track_id=2",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(
            accepted_after, accepted_before,
            "accepted 行的 payload 不得被改动（历史展示口径不回退）"
        );
    }

    /// #474-1（#10 AC3 选项 A「按档降级」）：失准档必须在**真实批量接受链路**上被降级。
    ///
    /// 这条用例存在的唯一理由，是钉住 `routes/scrape.rs` 里把提案源名交给写入侧的
    /// 那一处接线（`proposal_source`）。把它换成 `None` 时，写入侧查不到档键，
    /// 第 1 首会被直接写库、状态从 `pending` 变 `accepted`，本用例立刻红；
    /// 而 `patches.rs` 里的三条按档单测仍全绿——它们直接调写入层，不经过这条接线。
    ///
    /// 对照组刻意放在**另一档**（0.90-0.95，未失准）：它必须照常写入，证明降级
    /// 只作用于失准的那一档，而不是把整批都停掉（否则测试会因为「什么都不写」而假绿）。
    /// 全局熔断状态保持默认 `Auto`，不能让全局熔断替按档降级挡下写入。
    #[tokio::test]
    async fn apply_all_band_degraded_stratum_keeps_proposals_pending() {
        use axum::body::to_bytes;

        // 0.96 → 档 `0.95-0.99`（下面预置为失准档）；0.92 → 档 `0.90-0.95`（对照）。
        let fx = apply_fixture("band-degraded", &[(1, 0.96), (2, 0.92)]).await;
        {
            let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
            // 失准档：30 条样本全错 ⇒ Wilson 下界 0 < 0.95，且样本数正好达到 30 的门槛。
            conn.execute(
                "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
                 VALUES ('qq|0.95-0.99|mp3', 30, 0, unixepoch())",
                [],
            )
            .unwrap();
            assert_eq!(
                crate::automation::circuit_state(&conn),
                mt_core::CircuitState::Auto,
                "前置条件：全局熔断必须是 Auto，否则本用例测不到「按档」"
            );
            for (id, score) in [(1_i64, 0.96_f64), (2_i64, 0.92_f64)] {
                conn.execute(
                    "UPDATE scrape_proposal SET payload=?2 WHERE track_id=?1",
                    params![
                        id,
                        serde_json::json!({
                            "ok": false,
                            "score": score,
                            "reason": "文本召回",
                            "proposals": [
                                {
                                    "field": "title",
                                    "from": null,
                                    "to": format!("t{id}-title"),
                                    "source": "qq",
                                },
                                {
                                    "field": "album",
                                    "from": null,
                                    "to": format!("t{id}-album"),
                                    "source": "qq",
                                },
                            ],
                        })
                        .to_string()
                    ],
                )
                .unwrap();
            }
        }

        let res = api_scrape_apply_all(State(fx.st.clone())).await;
        // 必读响应体：不读的话后台任务的 panic/早退不会被发现
        let _ = to_bytes(res.into_body(), 1_000_000).await.unwrap();
        let (job_id, _, _) = wait_new_apply_job(&fx.st.db);
        let (status, progress, total, error) =
            wait_apply_job_terminal(&fx.st.db, job_id, &["failed", "done"]);
        assert_eq!(status, "done", "没有写入失败：{error}");
        assert_eq!((progress, total), (2, 2), "两首都应处理");

        let statuses = proposal_statuses(&fx.st.db);
        let status_of = |track_id: i64| {
            statuses
                .iter()
                .find(|(id, _)| *id == track_id)
                .map(|(_, s)| s.as_str())
                .unwrap_or("<missing>")
        };
        assert_eq!(
            status_of(1),
            "pending",
            "失准档的写入必须降级为建议、留在待确认：{statuses:?}"
        );
        assert_eq!(
            status_of(2),
            "accepted",
            "未失准的档必须照常写入（否则本用例证明不了「只降这一档」）：{statuses:?}"
        );

        let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
        let field = |track_id: i64, col: &str| -> String {
            conn.query_row(
                &format!("SELECT coalesce((SELECT {col} FROM tag WHERE track_id=?1),'')"),
                params![track_id],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(field(1, "title"), "", "失准档不得写标题");
        assert_eq!(field(1, "album"), "", "失准档不得写专辑");
        assert_eq!(field(2, "title"), "t2-title", "对照档应写入标题");
        assert_eq!(field(2, "album"), "t2-album", "对照档应写入专辑");
    }

    /// #500：失准档的源名必须取自提案 payload，而不是写死 `qq`。
    ///
    /// 上一条用例的提案源名与写死的值恰好都是 `qq`，所以把接线写成
    /// `Some("qq")` 时它照样绿 —— 而生产上 `musicbrainz` 来源的待确认提案
    /// 即使所在档已失准也会被直接写库并记成 `accepted`。
    ///
    /// 本用例只把 `musicbrainz` 那一档预置成失准，`qq` 档不预置。于是：
    /// - 源名取自 payload ⇒ 查到失准档 ⇒ 提案留在 `pending`、字段不写（绿）；
    /// - 源名写死成 `qq` ⇒ 查不到档键 ⇒ 直接写库、状态 `accepted`（红）。
    #[tokio::test]
    async fn apply_all_band_degraded_uses_proposal_source_name() {
        use axum::body::to_bytes;

        // 0.96 → 置信度档 `0.95-0.99`；rel_path 是 t1.mp3 ⇒ 文件类型 mp3。
        let fx = apply_fixture_with_source("band-degraded-src", &[(1, 0.96)], "musicbrainz").await;
        {
            let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
            // 30 条样本全错 ⇒ Wilson 下界 0 < 0.95，且样本数达到 30 的门槛。
            conn.execute(
                "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
                 VALUES ('musicbrainz|0.95-0.99|mp3', 30, 0, unixepoch())",
                [],
            )
            .unwrap();
            assert_eq!(
                crate::automation::degraded_lb(&conn, "musicbrainz", 0.96, "mp3"),
                Some(0.0),
                "前置条件：musicbrainz 这一档必须被判为失准"
            );
            assert_eq!(
                crate::automation::degraded_lb(&conn, "qq", 0.96, "mp3"),
                None,
                "反向对照：qq 这一档没有样本，源名写死成 qq 时会直接写库"
            );
            assert_eq!(
                crate::automation::circuit_state(&conn),
                mt_core::CircuitState::Auto,
                "前置条件：全局熔断必须是 Auto，否则测不到「按档」"
            );
        }

        let res = api_scrape_apply_all(State(fx.st.clone())).await;
        // 必读响应体：不读的话后台任务的 panic/早退不会被发现
        let _ = to_bytes(res.into_body(), 1_000_000).await.unwrap();
        let (job_id, _, _) = wait_new_apply_job(&fx.st.db);
        let (status, progress, total, error) =
            wait_apply_job_terminal(&fx.st.db, job_id, &["failed", "done"]);
        assert_eq!(status, "done", "没有写入失败：{error}");
        assert_eq!((progress, total), (1, 1), "这首应被处理");

        let statuses = proposal_statuses(&fx.st.db);
        assert_eq!(
            statuses.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>(),
            vec!["pending"],
            "按提案源名查到的失准档必须降级为建议、留在待确认：{statuses:?}"
        );

        let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
        let title: String = conn
            .query_row(
                "SELECT coalesce((SELECT title FROM tag WHERE track_id=1),'')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(title, "", "失准档不得写标题");
    }

    /// #99 AC：多源冲突未解决时，自动写入不得覆盖已有字段。
    ///
    /// NFO 与网络源冲突是典型形态：NFO 胜出但值不同（备选 qq），自动写入若直接
    /// 采纳就是「按票数静默改掉库里已有值」。本用例跑真实 `api_scrape_apply_all`
    /// 链路：把 `conflict_fields` 的接线去掉，第 1 首的 year 会被改成 2003、
    /// 状态变 accepted，立刻红。
    ///
    /// 另外两条边界：
    /// - 冲突但字段为空 → 补空照写（没有旧值可毁，冲突只说明两源说法不同）；
    /// - alternatives 归一化后同值 → 是「两个源同意」的证据，不算冲突，照常覆盖。
    #[tokio::test]
    async fn apply_all_conflict_gate_keeps_conflicted_overwrite_pending() {
        use axum::body::to_bytes;

        let fx = apply_fixture("conflict-gate", &[(1, 0.99), (2, 0.99), (3, 0.99)]).await;
        {
            let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
            // 覆盖场景需要 L2（L1 只补空，原因会是 policy:L1_fill_only）
            conn.execute(
                "INSERT INTO preference (key, value) VALUES ('automation_level','2')
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO tag (track_id, year, extras_json) VALUES (1, 2002, '{}')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO tag (track_id, title, extras_json) VALUES (3, '旧标题3', '{}')",
                [],
            )
            .unwrap();
            let set_payload = |track_id: i64, payload: serde_json::Value| {
                conn.execute(
                    "UPDATE scrape_proposal SET payload=?2 WHERE track_id=?1",
                    params![track_id, payload.to_string()],
                )
                .unwrap();
            };
            // 1：year 已有 2002；NFO 提案 2003、QQ 备选 1999 → 冲突，不许覆盖
            set_payload(
                1,
                serde_json::json!({
                    "margin": 0.50,
                    "proposals": [{
                        "field": "year", "from": "2002", "to": "2003", "source": "nfo",
                        "alternatives": [
                            {"field": "year", "source": "qq", "to": "1999", "score": 0.7}
                        ],
                    }],
                }),
            );
            // 2：同样的 NFO/QQ 冲突，但 album 为空 → 补空不受影响
            set_payload(
                2,
                serde_json::json!({
                    "margin": 0.50,
                    "proposals": [{
                        "field": "album", "from": null, "to": "新专辑2", "source": "nfo",
                        "alternatives": [
                            {"field": "album", "source": "qq", "to": "别专辑2", "score": 0.7}
                        ],
                    }],
                }),
            );
            // 3：备选只差标点（归一化后同值）→ 不是冲突，照常覆盖
            set_payload(
                3,
                serde_json::json!({
                    "margin": 0.50,
                    "proposals": [{
                        "field": "title", "from": "旧标题3", "to": "新标题3",
                        "source": "musicbrainz",
                        "alternatives": [
                            {"field": "title", "source": "qq", "to": "新标题3!", "score": 0.9}
                        ],
                    }],
                }),
            );
        }

        let res = api_scrape_apply_all(State(fx.st.clone())).await;
        // 必读响应体：不读的话后台任务的 panic/早退不会被发现
        let _ = to_bytes(res.into_body(), 1_000_000).await.unwrap();
        let (job_id, _, _) = wait_new_apply_job(&fx.st.db);
        let (status, progress, total, error) =
            wait_apply_job_terminal(&fx.st.db, job_id, &["failed", "done"]);
        assert_eq!(status, "done", "没有写入失败：{error}");
        assert_eq!((progress, total), (3, 3), "三首都应处理");

        let statuses = proposal_statuses(&fx.st.db);
        let status_of = |track_id: i64| {
            statuses
                .iter()
                .find(|(id, _)| *id == track_id)
                .map(|(_, s)| s.as_str())
                .unwrap_or("<missing>")
        };
        assert_eq!(
            status_of(1),
            "pending",
            "冲突覆盖不许写，必须留在待确认：{statuses:?}"
        );
        assert_eq!(
            status_of(2),
            "accepted",
            "冲突但字段为空，补空照写：{statuses:?}"
        );
        assert_eq!(
            status_of(3),
            "accepted",
            "同值备选不是冲突，照常覆盖：{statuses:?}"
        );

        let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
        let year: Option<i64> = conn
            .query_row("SELECT year FROM tag WHERE track_id=1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(year, Some(2002), "冲突时库里的已有年份不得被自动覆盖");
        let text = |track_id: i64, col: &str| -> String {
            conn.query_row(
                &format!("SELECT coalesce({col},'') FROM tag WHERE track_id=?1"),
                params![track_id],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(text(2, "album"), "新专辑2", "空字段照写");
        assert_eq!(text(3, "title"), "新标题3", "同值备选不拦覆盖");
    }

    /// 连续两轮「全部接受」：低分差的覆盖第二轮也不许写。
    ///
    /// 这条钉的是 `queue_for_review` 在**生产状态 `applying`** 下读得到原 payload：
    /// 若读不到，第一轮就会把 `margin` 一起覆盖掉，第二轮没有分差 → 直接覆盖写库。
    #[tokio::test]
    async fn apply_all_low_margin_overwrite_survives_second_round() {
        use axum::body::to_bytes;

        let fx = apply_fixture("margin-round2", &[(1, 0.99)]).await;
        {
            let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute(
                "INSERT INTO preference (key, value) VALUES ('automation_level','2')
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO tag (track_id, title, extras_json) VALUES (1, '旧标题1', '{}')",
                [],
            )
            .unwrap();
            conn.execute(
                "UPDATE scrape_proposal SET payload = json_set(payload, '$.margin', 0.03)",
                [],
            )
            .unwrap();
        }

        for round in 1..=2 {
            let prev_job = latest_apply_job(&fx.st.db).map(|j| j.0).unwrap_or(0);
            let res = api_scrape_apply_all(State(fx.st.clone())).await;
            let body: serde_json::Value =
                serde_json::from_slice(&to_bytes(res.into_body(), 1_000_000).await.unwrap())
                    .unwrap();
            assert_eq!(body["queued"], 1, "第 {round} 轮应领取这一首：{body}");
            let job_id = wait_apply_job_after(&fx.st.db, prev_job);
            let (status, progress, total, error) =
                wait_apply_job_terminal(&fx.st.db, job_id, &["failed", "done"]);
            assert_eq!(status, "done", "第 {round} 轮：{error}");
            assert_eq!((progress, total), (1, 1), "第 {round} 轮应处理一首");

            let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
            let title: String = conn
                .query_row(
                    "SELECT coalesce(title,'') FROM tag WHERE track_id=1",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(title, "旧标题1", "第 {round} 轮后低分差覆盖仍不得写库");
            let status: String = conn
                .query_row(
                    "SELECT status FROM scrape_proposal WHERE track_id=1",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(status, "pending", "第 {round} 轮后仍应留在待确认");
            let payload: String = conn
                .query_row(
                    "SELECT payload FROM scrape_proposal WHERE track_id=1",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let p: serde_json::Value = serde_json::from_str(&payload).unwrap();
            assert_eq!(p["margin"], 0.03, "第 {round} 轮后提案仍要带着候选分差");
        }
    }

    /// 保留项超过固定窗口（旧实现是 64）时，同一批也必须把它们都处理掉，
    /// 不能只处理前 64 首就报 done、让后面的永远轮不到。
    #[tokio::test]
    async fn apply_all_processes_preserved_items_beyond_a_single_window() {
        use axum::body::to_bytes;

        const N: i64 = 65;
        let tracks: Vec<(i64, f64)> = (1..=N).map(|id| (id, 0.99)).collect();
        let fx = apply_fixture("margin-window", &tracks).await;
        {
            let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute(
                "INSERT INTO preference (key, value) VALUES ('automation_level','2')
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO tag (track_id, title, extras_json)
                 SELECT id, '旧标题'||id, '{}' FROM track",
                [],
            )
            .unwrap();
            conn.execute(
                "UPDATE scrape_proposal SET payload = json_set(payload, '$.margin', 0.03)",
                [],
            )
            .unwrap();
        }

        let res = api_scrape_apply_all(State(fx.st.clone())).await;
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 1_000_000).await.unwrap()).unwrap();
        assert_eq!(body["queued"], N, "本批应覆盖全部待确认项：{body}");
        let (job_id, _, _) = wait_new_apply_job(&fx.st.db);
        let (status, progress, total, error) =
            wait_apply_job_terminal(&fx.st.db, job_id, &["failed", "done"]);
        assert_eq!(status, "done", "{error}");
        assert_eq!(
            (progress, total),
            (N, N),
            "保留项超过窗口时也必须全部处理，不能只处理前 64 首"
        );

        let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
        let overwritten: i64 = conn
            .query_row("SELECT count(*) FROM tag WHERE title LIKE 't%'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(overwritten, 0, "低分差覆盖一首都不许写");
        let pending: i64 = conn
            .query_row(
                "SELECT count(*) FROM scrape_proposal WHERE status='pending'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(pending, N, "全部留在待确认");
    }

    #[tokio::test]
    async fn apply_all_isolates_single_item_failure_and_finishes_other_items() {
        use axum::body::to_bytes;

        // 分数必须都过精度门控：低分会被「保留待确认」而不是 accepted，
        // 那样就无法区分「失败隔离」与「分级拦下」。
        let fx = apply_fixture("isolate", &[(1, 1.0), (2, 0.99), (3, 0.98)]).await;
        {
            let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute_batch(
                "CREATE TRIGGER inject_track1_failure BEFORE INSERT ON tag_version
                 WHEN NEW.track_id = 1
                 BEGIN SELECT RAISE(ABORT, 'injected failure for track 1'); END;",
            )
            .unwrap();
        }
        let res = api_scrape_apply_all(State(fx.st.clone())).await;
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 1_000_000).await.unwrap()).unwrap();
        assert_eq!(body["queued"], 3, "夹具 3 首都应进本批：{body}");

        let (job_id, _, _) = wait_new_apply_job(&fx.st.db);
        let (status, progress, total, error) =
            wait_apply_job_terminal(&fx.st.db, job_id, &["failed", "done"]);
        assert_eq!(status, "failed", "有失败项不得谎报 done：{error}");
        assert_eq!((progress, total), (3, 3), "失败项也计入已处理/本批总数");
        assert!(
            error.contains("1 首写入失败"),
            "失败计数应写进 job.error：{error}"
        );

        let statuses = proposal_statuses(&fx.st.db);
        // 结构化计数优先：job.error 只是给用户看的辅助文案。
        assert_eq!(
            statuses.iter().filter(|(_, s)| s == "failed").count(),
            1,
            "只有注入失败的那一首应计 failed：{statuses:?}"
        );
        assert_eq!(
            statuses.iter().filter(|(_, s)| s == "accepted").count(),
            2,
            "另外两首必须 accepted：{statuses:?}"
        );
        assert_eq!(
            proposal_status_count(&fx.st.db, "applying"),
            0,
            "终态不得留下 applying 悬挂行"
        );
        assert_eq!(
            proposal_status_count(&fx.st.db, "pending"),
            0,
            "整批跑完后不得有残留 pending"
        );
        assert_eq!(
            proposal_status_count(&fx.st.db, "noop"),
            0,
            "有实际字段写入的项不应落 noop"
        );
        let status_of = |track_id: i64| {
            statuses
                .iter()
                .find(|(id, _)| *id == track_id)
                .map(|(_, s)| s.as_str())
                .unwrap_or("<missing>")
        };
        assert_eq!(status_of(1), "failed", "失败项必须落 failed 供退避重试");
        assert_eq!(status_of(2), "accepted", "前面的失败不得拖垮后续曲目");
        assert_eq!(status_of(3), "accepted", "整批必须继续跑完");
        // 一次失败不能回滚整批：只有失败曲没有版本，其余两项各有一条。
        assert_eq!(tag_version_count(&fx.st.db, 1), 0);
        assert_eq!(tag_version_count(&fx.st.db, 2), 1);
        assert_eq!(tag_version_count(&fx.st.db, 3), 1);
        assert_eq!(tag_title(&fx.st.db, 2).as_deref(), Some("t2-title"));
        assert_eq!(tag_title(&fx.st.db, 3).as_deref(), Some("t3-title"));
        assert!(tag_title(&fx.st.db, 1).is_none(), "失败曲不得写 tag");

        // 失败 payload 保留原提案（retry-failed 闭环依赖）并落退避信息。
        let (payload, retry_count, next_retry_at): (String, i64, i64) = {
            let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
            conn.query_row(
                "SELECT payload, retry_count, next_retry_at FROM scrape_proposal WHERE track_id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap()
        };
        let p: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(p["error"], true);
        assert_eq!(
            p["proposals"][0]["to"], "t1-title",
            "失败不能清空原提案，否则 retry-failed 后无字段可写"
        );
        assert!(retry_count >= 1, "写失败必须递增 retry_count");
        assert!(next_retry_at > 0, "写失败必须持久化 next_retry_at");
    }

    #[test]
    fn unified_selection_ranks_candidates_with_core_engine() {
        let hits = vec![
            hit("qq", "完全不同的歌", "别人", false),
            hit("netease", "晴天", "周杰伦", false),
        ];
        let picked = select_unified_hit(&local(), &hits, 0.6).expect("应选出正确候选");
        assert_eq!(picked.hit.source, "netease");
        assert!(picked.score > 0.95, "统一打分应接近 1.0：{}", picked.score);
        assert!(picked.accepted, "高分且无并列候选应通过 recognizer 判定");
    }

    #[test]
    fn unified_selection_keeps_fingerprint_miss_marker() {
        let hits = vec![hit("netease", "晴天", "周杰伦", true)];
        let picked = select_unified_hit(&local(), &hits, 0.6).expect("应选出候选");
        assert!(picked.hit.fingerprint_miss, "指纹未命中的标记不能丢");
    }

    /// #707 第 1 条：「引擎字段 → 数组下标」这一步无法由纯函数 `field_confidence_json`
    /// 的用例钉住（那里只钉键序）。这里让**专辑不同、时长相同**，断言
    /// `album < 1.0` 且 `duration == 1.0` —— 把 `breakdown_values` 里的
    /// album 与 duration 对调，本用例红，而只钉键序的用例仍绿。
    #[test]
    fn unified_selection_maps_engine_dimensions_to_field_confidence_by_position() {
        // 下标口径来自 `ScoreBreakdown::known`：0 title / 1 artist / 2 album /
        // 3 duration / 4 track / 5 trust / 6 year。
        const ALBUM: usize = 2;
        const DURATION: usize = 3;
        let mut candidate = hit("netease", "晴天", "周杰伦", false);
        candidate.meta.album = Some("范特西".into());
        candidate.meta.duration_sec = 269;
        let picked = select_unified_hit(&local(), &[candidate], 0.0).expect("应选出候选");
        let fc = picked.field_confidence;
        assert!(
            fc[ALBUM] < 1.0,
            "专辑不同，album 置信度必须小于 1（否则下标错位）：{fc:?}"
        );
        assert!(
            fc[DURATION] > 0.99,
            "时长相同，duration 置信度必须接近 1（否则下标错位）：{fc:?}"
        );
    }

    /// #210 机械重构等价性证明：参考函数是重构前 `select_unified_hit` 的逐字副本
    /// （按值拿走 Vec）；对代表输入分别跑旧/新两条路径，逐字段比对选择结果，
    /// 证明去掉 `hits.clone()`、改为借用 slice 后行为完全一致。
    #[test]
    fn unified_selection_borrowed_slice_matches_owned_vec_reference() {
        fn select_owned_reference(
            local: &TrackMeta,
            hits: Vec<textsource::UnifiedHit>,
            min_score: f64,
        ) -> Option<SelectedHit> {
            if hits.is_empty() {
                return None;
            }
            let metas: Vec<TrackMeta> = hits.iter().map(|h| h.meta.clone()).collect();
            let rec = recognize(
                local,
                &metas,
                &Weights::default(),
                min_score,
                mt_core::MIN_MARGIN,
            );
            let top = rec.ranked.first()?;
            let mut hit = hits.get(top.index)?.clone();
            hit.score = top.score;
            hit.reason = format!(
                "{}（综合 {:.2}，分差 {:.2}{}）",
                hit.reason,
                top.score,
                rec.margin,
                if rec.ambiguous { "，不确定" } else { "" }
            );
            Some(SelectedHit {
                hit,
                score: top.score,
                margin: rec.margin as f32,
                ambiguous: rec.ambiguous,
                second_score: rec.ranked.get(1).map(|s| s.score),
                accepted: rec.best.is_some() && !rec.ambiguous,
                known: top.breakdown.known,
                field_confidence: breakdown_values(&top.breakdown),
            })
        }

        // SelectedHit 没有 PartialEq：把全部可观察字段展开成签名再比对。
        fn signature(sel: &SelectedHit) -> String {
            format!(
                "source={} src_score={} reason={} fp_miss={} meta={:?} proposals={:?} \
                 score={} margin={} ambiguous={} second_score={:?} accepted={} fc={:?}",
                sel.hit.source,
                sel.hit.score,
                sel.hit.reason,
                sel.hit.fingerprint_miss,
                sel.hit.meta,
                sel.hit.proposals,
                sel.score,
                sel.margin,
                sel.ambiguous,
                sel.second_score,
                sel.accepted,
                sel.field_confidence,
            )
        }

        let mut with_proposals = hit("qq", "晴天", "周杰伦", false);
        with_proposals.proposals.push(musicbrainz::Proposal {
            script_only: false,
            field: "title".into(),
            from: Some("晴天".into()),
            to: "晴天 (Live)".into(),
            source: "qq".into(),
            alternatives: Vec::new(),
        });

        let cases: Vec<(&str, Vec<textsource::UnifiedHit>)> = vec![
            ("empty", Vec::new()),
            ("single", vec![hit("netease", "晴天", "周杰伦", false)]),
            (
                "conflicting",
                vec![
                    hit("qq", "完全不同的歌", "别人", false),
                    hit("netease", "晴天", "周杰伦", false),
                ],
            ),
            (
                "tie",
                vec![
                    hit("qq", "晴天", "周杰伦", false),
                    hit("netease", "晴天", "周杰伦", false),
                ],
            ),
            (
                "fingerprint-miss",
                vec![hit("netease", "晴天", "周杰伦", true)],
            ),
            ("with-proposals", vec![with_proposals]),
        ];

        for (name, hits) in cases {
            for min_score in [0.6_f64, mt_core::MIN_SCORE] {
                let expected = select_owned_reference(&local(), hits.clone(), min_score);
                let actual = select_unified_hit(&local(), &hits, min_score);
                assert_eq!(
                    expected.is_none(),
                    actual.is_none(),
                    "case {name} min_score={min_score}: 是否选出候选必须一致"
                );
                if let (Some(expected), Some(actual)) = (expected, actual) {
                    assert_eq!(
                        signature(&expected),
                        signature(&actual),
                        "case {name} min_score={min_score}: 借用 slice 与旧版按值 Vec 的选择结果必须一致"
                    );
                }
            }
        }
    }

    #[test]
    fn agreeing_local_sidecar_beats_conflicting_online_source() {
        let mut sidecar = hit("mt.json", "晴天", "周杰伦", false);
        sidecar.reason = "本地 sidecar 与标签一致".into();
        // 无字段差异也必须参与排序：它是最强的「不要信在线源」信号。
        let conflicting = hit("qq", "完全不同的歌", "别人", false);
        let out = outcome_from_hits(&local(), vec![conflicting, sidecar], None, true);
        assert!(out.proposals.is_empty(), "本地证据一致时不覆盖");
        assert_eq!(proposal_status(&out.to_payload()), "noop");
    }

    /// #100 的「单源」一类（生产路径）：单命中、非 AcoustID 源的提案必须留在待确认。
    ///
    /// 既有的 #100 生产路径用例只覆盖「两源冲突」，「单源」这一类此前没有任何用例。
    /// 单命中时没有第二个来源可比，`alternatives` 无从产生，但提案本身照样要落到
    /// 待确认队列：`ok` 的判定含 `sel.hit.source == "acoustid"`，文本兜底源
    /// （NFO / QQ / 网易云）单源命中时 `ok` 必为 false；`proposal_status` 因提案
    /// 非空而为 "pending"。
    ///
    /// 这里单候选的 margin = 得分 − 0（没有第二名），远大于 MIN_MARGIN，
    /// 因此**不是 ambiguous**——`ok=false` **只**由「源不是 AcoustID」造成，
    /// 与两源冲突无关（变异自证：把 `source == "acoustid"` 判成恒真，本用例立刻红）。
    #[test]
    fn single_source_hit_is_review_level_and_pending() {
        let mut nfo = hit("nfo", "晴天", "周杰伦", false);
        nfo.proposals = vec![proposal("title", "晴天", "晴天 (Live)", "nfo")];
        let out = outcome_from_hits(&local(), vec![nfo], None, false);
        assert_eq!(
            out.proposals.len(),
            1,
            "单源的提案要保留下来供人工复核：{:?}",
            out.proposals
        );
        let p = &out.proposals[0];
        assert_eq!(p.field, "title");
        assert_eq!(p.to, "晴天 (Live)");
        assert!(
            p.alternatives.is_empty(),
            "单源没有第二个来源，alternatives 必须为空：{:?}",
            p.alternatives
        );
        assert!(!out.ok, "非 AcoustID 源的提案一律不进自动写盘（ok=false）");
        assert_eq!(
            proposal_status(&out.to_payload()),
            "pending",
            "单源提案也要落到待确认队列"
        );
        // R334-03：必须显式断言「候选只有一条」。上面四条（提案数 1、无 alternatives、
        // !ok、pending）对「两源同值」同样成立，fixture 一旦改成两源就会静默脱节。
        // outcome 没有来源个数/来源列表字段，最近的可观测等价物是 second_score：
        // 它取自 recognize 的第二名，只有候选 ≥2 时才存在（fuse 侧对应 sources.len()==1）。
        assert!(
            out.second_score.is_none(),
            "单源只有一条候选，不应存在第二名：second_score={:?}",
            out.second_score
        );
    }

    /// 与 `local()` 全面不一致的候选：七维归一化相似度必然低于采纳线（0.6）。
    ///
    /// 只用于「低分该怎么处理」的口径用例：本地侧车与在线源喂同一个低分候选，
    /// 行为必须**不同**——侧车进复核，在线源丢弃。
    fn conflicting_meta(source: &str) -> textsource::UnifiedHit {
        let mut h = hit(source, "Seven Miles", "Someone Else", false);
        h.meta.album = Some("Other Album".into());
        h.meta.year = Some(1999);
        h.meta.duration_sec = 0;
        h.meta.track_no = None;
        h
    }

    /// #493 验收 1：本地 `.mt.json` 与现标签不一致时，**不能**被在线源的相似度
    /// 采纳线一刀切丢掉。低分在这里是「有差异」的证据，不是「猜不准」——
    /// 带真实字段差异的侧车必须进复核队列（ok=false，不自动写入）。
    #[test]
    fn conflicting_mt_json_sidecar_enters_review_below_floor() {
        let mut sidecar = conflicting_meta("mt.json");
        sidecar.proposals = vec![proposal("title", "晴天", "Seven Miles", "mt.json")];
        sidecar.reason = "本地 .mt.json（用户维护，最高可信）".into();
        let out = outcome_from_hits(&local(), vec![sidecar], None, false);
        assert!(
            out.score.unwrap_or(1.0) < mt_core::MIN_SCORE,
            "夹具必须真的低于采纳线：{:?}",
            out.score
        );
        assert_eq!(
            out.proposals.len(),
            1,
            "本地侧车的字段差异必须保留为复核建议：{:?}",
            out.proposals
        );
        assert_eq!(out.proposals[0].to, "Seven Miles");
        assert!(!out.ok, "本地侧车差异不得自动写入（ok=false）");
        assert_eq!(
            proposal_status(&out.to_payload()),
            "pending",
            "侧车差异必须落到待确认队列"
        );
        let reason = out.reason.unwrap_or_default();
        assert!(
            reason.contains("进复核") && reason.contains("不自动写入"),
            "界面要能解释「为什么进复核、为什么不自动写」：{reason}"
        );
    }

    /// #655 / 父单 #7 AC1：提案 payload 必须带七维 known 掩码，且「缺值的那一维」
    /// 真的被判成 unknown —— 用户才知道那个 0.5 是「中性缺值」还是「一半像」。
    ///
    /// 变异自证：删掉 `to_payload` 里的 `"known"` 键 → 本用例红；
    /// 把取值改成恒 `true` → 本用例红（album/duration/track/year 应为 false）。
    #[test]
    fn proposal_payload_carries_seven_dim_known_mask() {
        // 本地只有 title + artist：album / duration / track / year 两边不齐，
        // 这四维没有可比信息（known=false）；trust 恒有值（引擎口径）。
        let mut only_text = local();
        only_text.album = None;
        only_text.duration_sec = 0;
        only_text.track_no = None;
        only_text.year = None;
        let mut nfo = hit("nfo", "晴天", "周杰伦", false);
        nfo.proposals = vec![proposal("title", "晴天", "晴天 (Live)", "nfo")];
        let out = outcome_from_hits(&only_text, vec![nfo], None, false);
        let payload = out.to_payload();
        let known = payload
            .get("known")
            .and_then(|v| v.as_object())
            .unwrap_or_else(|| panic!("提案 payload 必须带 known 掩码：{payload}"));
        for (dim, want) in [
            ("title", true),
            ("artist", true),
            ("album", false),
            ("duration", false),
            ("track", false),
            ("trust", true),
            ("year", false),
        ] {
            assert_eq!(
                known.get(dim).and_then(|v| v.as_bool()),
                Some(want),
                "known.{dim} 应为 {want}：{payload}"
            );
        }
        assert_eq!(known.len(), 7, "known 必须是七维，不多不少：{payload}");
    }

    /// 没有候选时 payload 的 `known` 是 `null`（未知），不是七维全 `false`。
    ///
    /// 两者语义不同：`null` = 这一轮没走到打分；全 `false` = 打过分且每一维都没信息。
    /// 合并它们会让旧记录/空结果在界面上凭空长出七个「没有可比信息」的维度。
    #[test]
    fn no_candidate_leaves_known_null_not_all_false() {
        let out = outcome_from_hits(&local(), Vec::new(), None, false);
        assert!(
            out.known.is_none(),
            "没有候选就不该有 known 掩码：{:?}",
            out.known
        );
        let payload = out.to_payload();
        assert!(
            payload.get("known").is_some_and(|v| v.is_null()),
            "`known` 键必须存在且为 null（未知），不能缺席也不能是七维 false：{payload}"
        );
        // 逐字段置信度与 known 成对：这一轮没打分，两者都必须是 null。
        assert!(
            payload.get("field_confidence").is_some_and(|v| v.is_null()),
            "没有候选时 field_confidence 同样为 null，不能是七维数字：{payload}"
        );
    }

    /// #7 AC1：提案 payload 带逐字段置信度，键与 `known` 是同一套七维。
    ///
    /// 变异自证：把 `field_confidence_json` 的 known 判断去掉（未知维也写数字）
    /// → 本用例与下面的 null 用例一起红。
    #[test]
    fn proposal_payload_carries_per_field_confidence() {
        let mut nfo = hit("nfo", "晴天", "周杰伦", false);
        nfo.proposals = vec![proposal("title", "晴天", "晴天 (Live)", "nfo")];
        let out = outcome_from_hits(&local(), vec![nfo], None, false);
        let payload = out.to_payload();
        let fc = payload
            .get("field_confidence")
            .and_then(|v| v.as_object())
            .unwrap_or_else(|| panic!("提案 payload 必须带 field_confidence：{payload}"));
        assert_eq!(fc.len(), 7, "逐字段置信度必须是七维，不多不少：{payload}");
        for (dim, value) in fc {
            let n = value
                .as_f64()
                .unwrap_or_else(|| panic!("{dim} 应是数值相似度：{payload}"));
            assert!(
                (0.0..=1.0).contains(&n),
                "{dim} 的置信度必须落在 0..=1，实际 {n}：{payload}"
            );
        }
        // local() 与 hit() 的标题逐字相同 ⇒ 标题相似度是满分，不是「看起来还行」。
        assert_eq!(
            fc["title"].as_f64(),
            Some(1.0),
            "逐字相同的标题置信度应为 1.0：{payload}"
        );
    }

    /// 未知维必须是 null，不能写出引擎内部的中性占位 0.5。
    ///
    /// 那个 0.5 不参与归一化总分，是「两边没有可比信息」的占位；照抄给用户
    /// 就会被读成「一半像」。这正是 #7 要消除的误导。
    #[test]
    fn field_confidence_writes_null_for_unknown_dimensions() {
        // 本地只有 title + artist/trust：album / duration / track / year 没有可比信息。
        let mut only_text = local();
        only_text.album = None;
        only_text.duration_sec = 0;
        only_text.track_no = None;
        only_text.year = None;
        let mut nfo = hit("nfo", "晴天", "周杰伦", false);
        nfo.proposals = vec![proposal("title", "晴天", "晴天 (Live)", "nfo")];
        let out = outcome_from_hits(&only_text, vec![nfo], None, false);
        let payload = out.to_payload();
        let fc = payload
            .get("field_confidence")
            .and_then(|v| v.as_object())
            .unwrap_or_else(|| panic!("提案 payload 必须带 field_confidence：{payload}"));
        let known = payload
            .get("known")
            .and_then(|v| v.as_object())
            .unwrap_or_else(|| panic!("提案 payload 必须带 known：{payload}"));
        // 两个对象同键：null 的位置必须与 known=false 逐一对应，不能错位。
        for (dim, value) in fc {
            let k = known
                .get(dim)
                .and_then(|v| v.as_bool())
                .unwrap_or_else(|| panic!("known 缺维度 {dim}：{payload}"));
            if k {
                assert!(
                    value.as_f64().is_some(),
                    "known=true 的 {dim} 必须有数值：{payload}"
                );
            } else {
                assert!(
                    value.is_null(),
                    "known=false 的 {dim} 必须是 null，不能写中性占位：{payload}"
                );
            }
        }
        assert!(
            fc["album"].is_null() && fc["duration"].is_null(),
            "本地没有专辑/时长 ⇒ 这两维不可比：{payload}"
        );
    }

    /// 逐字段置信度的端点值原样保留：0 与 1 都是合法相似度。
    ///
    /// 被夹取到 0.01、或「为了好看」抬到 0.5，都是在篡改证据。
    /// 变异自证：把 album 与 duration 两个键对调 → 本用例红。
    #[test]
    fn field_confidence_json_preserves_endpoints_and_keys() {
        let all = field_confidence_json([0.0, 1.0, 0.25, 0.5, 1.0, 0.0, 1.0], [true; 7]);
        assert_eq!(all["title"], 0.0);
        assert_eq!(all["artist"], 1.0);
        assert_eq!(all["album"], 0.25);
        assert_eq!(all["duration"], 0.5);
        assert_eq!(all["track"], 1.0);
        assert_eq!(all["trust"], 0.0);
        assert_eq!(all["year"], 1.0);

        // 未知维：引擎给了数字也照样写 null。
        let partial =
            field_confidence_json([0.5; 7], [true, false, true, false, true, true, false]);
        assert_eq!(partial["title"], 0.5);
        assert!(partial["artist"].is_null(), "known=false ⇒ null");
        assert!(partial["duration"].is_null(), "known=false ⇒ null");
        assert!(partial["year"].is_null(), "known=false ⇒ null");
    }

    /// 同样的低分候选若来自**在线源**，仍然按弱猜测丢弃，不进复核队列。
    /// 与上一条成对：证明开的是「本地侧车」这一个口子，不是把采纳线整体拆掉。
    #[test]
    fn conflicting_online_source_below_floor_stays_noop() {
        let mut online = conflicting_meta("qq");
        online.proposals = vec![proposal("title", "晴天", "Seven Miles", "qq")];
        let out = outcome_from_hits(&local(), vec![online], None, false);
        assert!(
            out.proposals.is_empty(),
            "在线源的弱猜测不得进复核队列：{:?}",
            out.proposals
        );
        assert_eq!(proposal_status(&out.to_payload()), "noop");
        let reason = out.reason.unwrap_or_default();
        assert!(
            reason.contains("低于采纳下限"),
            "丢弃时必须留下可解释的原因：{reason}"
        );
    }

    /// 只有简繁差异的侧车不进复核：整库繁体用户不该被这种条目刷满队列。
    #[test]
    fn script_only_sidecar_difference_does_not_flood_review() {
        let mut sidecar = conflicting_meta("mt.json");
        let mut p = proposal("title", "晴天", "晴天", "mt.json");
        p.script_only = true;
        sidecar.proposals = vec![p];
        let out = outcome_from_hits(&local(), vec![sidecar], None, false);
        assert!(
            out.proposals.is_empty(),
            "纯简繁差异不建复核条目：{:?}",
            out.proposals
        );
        assert_eq!(proposal_status(&out.to_payload()), "noop");
    }

    /// #100 四类之一（生产路径）：本地 NFO 与网络源（QQ）同字段不同值。
    ///
    /// 统一识别按来源可信度排序：NFO（TRUST_NFO=0.9）压过 QQ（0.7），
    /// 顶层写盘集合取 NFO 的值；QQ 的异值必须保留为 alternatives；
    /// 低可信网络源排在输入最前：若实现退化成「第一个候选赢」，本用例 RED。
    ///
    /// R299-M1：两源候选的年份统一设为 2003（与本地 2002 差 1 年按同年计分），
    /// 让「源信任度」成为唯一差异维度。旧 fixture 里 QQ 候选给 1999，
    /// year_sim 的 0.04 权重贡献 0.040 分差，盖过信任度的 0.06×(0.9−0.7)=0.012，
    /// 把 NFO 信任度降到 0.5（低于 QQ）用例仍绿——等于没守住这条规则。
    ///
    /// 自动写盘的事实口径：**非 AcoustID 源的提案一律不进自动写盘**
    /// （`ok=false` → `status=pending`）；冲突值保留在 alternatives。
    /// `ok` 的判定是 `accepted && !ambiguous && source=="acoustid" && !fingerprint_miss`：
    /// 本用例里胜者源不是 AcoustID，且两源分差 0.012 < MIN_MARGIN 0.05（ambiguous），
    /// **两个条件各自都足以让 ok=false**——都与「冲突」本身无关；
    /// `status=pending` 也只因为提案非空。
    #[test]
    fn nfo_vs_network_conflict_keeps_alternatives_and_review_mark() {
        let mut local = local();
        local.year = Some(2002);

        let mut qq = hit("qq", "晴天", "周杰伦", false);
        // 候选 meta 年份与 NFO 相同（提案值仍是 1999）：meta 只喂七维打分，
        // 年份维度对两源同分，胜负只剩信任度一个变量。
        qq.meta.year = Some(2003);
        qq.meta.source_trust = 0.7;
        qq.proposals = vec![proposal("year", "2002", "1999", "qq")];

        let mut nfo = hit("nfo", "晴天", "周杰伦", false);
        nfo.meta.year = Some(2003);
        nfo.meta.source_trust = mt_sources::nfo::TRUST_NFO;
        nfo.proposals = vec![proposal("year", "2002", "2003", "nfo")];

        let out = outcome_from_hits(&local, vec![qq, nfo], None, false);

        assert_eq!(
            out.proposals.len(),
            1,
            "只应有 NFO 的 year 建议：{:?}",
            out.proposals
        );
        let p = &out.proposals[0];
        assert_eq!(p.field, "year");
        assert_eq!(p.to, "2003", "NFO 的可信度高于 QQ，应选 NFO 的值");
        assert_eq!(p.source, "nfo");
        assert!(
            p.alternatives
                .iter()
                .any(|a| a.source == "qq" && a.to.as_deref() == Some("1999")),
            "网络源的异值必须保留为 alternatives：{:?}",
            p.alternatives
        );
        assert!(
            !out.ok,
            "非 AcoustID 源的提案一律不进自动写盘（与是否冲突无关）"
        );
        assert_eq!(
            proposal_status(&out.to_payload()),
            "pending",
            "非 AcoustID 源的提案要落到待确认队列"
        );
        // 手算（七维全已知，den=1.0）：其余五维两源同为 1.0（合计 0.90），
        // 年份同为 2003（0.04），分差只能来自信任度 0.06×(0.9−0.7)=0.012。
        // 若胜者其实靠年份等别的维度赢，这里会立刻偏出 0.012。
        let margin = out.top_score.expect("胜者必须有 top_score")
            - out.second_score.expect("两源在场必须有 second_score");
        assert!(
            (margin - 0.012).abs() < 1e-4,
            "分差必须恰为信任度差 0.06×(0.9-0.7)=0.012，实际 {margin}"
        );
    }

    /// R299-M1 镜像自证：fixture 与上一用例完全一致，只把两源信任度对调
    /// （QQ 拿走 TRUST_NFO=0.9，NFO 降到 0.7）→ 胜者必须翻转成 QQ，分差不变。
    /// 若上一用例其实靠年份等别的维度取胜，对调信任度不会翻转胜者，本用例 RED。
    ///
    /// 自动写盘的事实口径同上一用例：**非 AcoustID 源的提案一律不进自动写盘**
    /// （`ok=false` → `status=pending`）；冲突值保留在 alternatives。
    /// 谁赢都一样：胜者源不是 AcoustID，且分差 0.012 < MIN_MARGIN 0.05（ambiguous）。
    #[test]
    fn nfo_vs_network_winner_flips_when_trust_swapped() {
        let mut local = local();
        local.year = Some(2002);

        let mut qq = hit("qq", "晴天", "周杰伦", false);
        qq.meta.year = Some(2003);
        // 对调：这次高信任度在 QQ 一侧。
        qq.meta.source_trust = mt_sources::nfo::TRUST_NFO;
        qq.proposals = vec![proposal("year", "2002", "1999", "qq")];

        let mut nfo = hit("nfo", "晴天", "周杰伦", false);
        nfo.meta.year = Some(2003);
        nfo.meta.source_trust = 0.7;
        nfo.proposals = vec![proposal("year", "2002", "2003", "nfo")];

        let out = outcome_from_hits(&local, vec![qq, nfo], None, false);

        assert_eq!(
            out.proposals.len(),
            1,
            "只应有 QQ 的 year 建议：{:?}",
            out.proposals
        );
        let p = &out.proposals[0];
        assert_eq!(p.field, "year");
        assert_eq!(p.source, "qq", "信任度对调后胜者必须翻转");
        assert_eq!(p.to, "1999", "顶层写盘值必须跟着高信任度源走");
        assert!(
            p.alternatives
                .iter()
                .any(|a| a.source == "nfo" && a.to.as_deref() == Some("2003")),
            "落败 NFO 的异值必须保留为 alternatives：{:?}",
            p.alternatives
        );
        assert!(
            !out.ok,
            "非 AcoustID 源的提案一律不进自动写盘（谁赢都一样）"
        );
        assert_eq!(
            proposal_status(&out.to_payload()),
            "pending",
            "非 AcoustID 源的提案要落到待确认队列"
        );
        // 对调只交换两源的信任度，不改变 0.06×(0.9−0.7) 的分差绝对值。
        let margin = out.top_score.expect("胜者必须有 top_score")
            - out.second_score.expect("两源在场必须有 second_score");
        assert!(
            (margin - 0.012).abs() < 1e-4,
            "分差绝对值应仍为 0.012，实际 {margin}"
        );
    }

    #[test]
    fn outcome_payload_keeps_structured_margin_and_scores() {
        let hits = vec![
            hit("qq", "晴天", "周杰伦", false),
            hit("netease", "晴天", "周杰伦", false),
        ];
        let out = outcome_from_hits(&local(), hits, None, false);
        let payload = out.to_payload();
        let margin = payload
            .get("margin")
            .and_then(|v| v.as_f64())
            .expect("新 payload 必须带机器可读 margin");
        assert_eq!(margin, 0.0, "同分候选的 margin 必须为 0");
        assert_eq!(
            payload.get("ambiguous").and_then(|v| v.as_bool()),
            Some(true),
            "同分候选必须与纯识别引擎一致地标为不确定"
        );
        assert!(
            payload
                .get("top_score")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
                > 0.95,
            "top_score 应来自统一识别：{payload}"
        );
        assert!(
            payload
                .get("second_score")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
                > 0.95,
            "同曲两源的 second_score 应可读取：{payload}"
        );
    }

    /// #209 / review:crates/mt-server/src/routes/scrape.rs:maintainability:evidence-no-consumer
    /// 源码守卫：evidence 只经 payload 落库/回传；消费方待 #99，写路径目前不读它。
    /// 与 `unselected_source_candidates_never_enter_writable_proposals` 的运行时断言互补。
    #[test]
    fn evidence_reaches_payload_only_and_never_the_write_path() {
        let src = include_str!("scrape.rs");

        // 出口：to_payload 必须把 evidence 放进 payload（持久化 + 回传都走这里）。
        let payload_start = src.find("fn to_payload(").expect("to_payload 定义必须存在");
        let tail = &src[payload_start..];
        let payload_body = &tail[..tail.find("\n    }\n").unwrap_or(tail.len())];
        assert!(
            payload_body.contains("\"evidence\": self.evidence"),
            "evidence 必须随 payload 落库/回传：\n{payload_body}"
        );

        // 收集口：非选中源候选只进 evidence，绝不提升到顶层可写集合 proposals。
        let collect_start = src
            .find("fn collect_multi_source_evidence(")
            .expect("collect_multi_source_evidence 定义必须存在");
        let tail = &src[collect_start..];
        let collect_body = &tail[..tail.find("\nfn ").unwrap_or(tail.len())];
        assert!(
            collect_body.contains("evidence.push("),
            "非写盘证据集合必须仍然生成：\n{collect_body}"
        );
        assert!(
            !collect_body.contains("top.push(")
                && !collect_body.contains("top.insert(")
                && !collect_body.contains("top.extend("),
            "evidence 不得进入顶层 proposals 写盘集合（ConfirmedPatch 口）：\n{collect_body}"
        );

        // 消费口：payload 的 evidence 键还没有读取方（#99 未实现）。
        // 用 concat! 拼 needle，避免守卫自身的源码文本误命中。
        let read_back = concat!("get", "(\"evidence\")");
        let index_back = concat!("[", "\"evidence\"", "]");
        assert!(
            !src.contains(read_back) && !src.contains(index_back),
            "刮削路径不得从 payload 读回 evidence 喂给写路径（消费方待 #99）"
        );
        let worker_src = include_str!("../lib.rs");
        assert!(
            !worker_src.contains(read_back) && !worker_src.contains(index_back),
            "worker 持久化/排队路径不得读回 evidence（消费方待 #99）"
        );
    }

    #[test]
    fn old_payload_without_signals_stays_pending_review() {
        let legacy = serde_json::json!({
            "ok": false,
            "score": 0.93,
            "proposals": [{ "field": "title", "from": "旧值", "to": "晴天" }],
        });
        assert_eq!(proposal_status(&legacy), "pending");
        assert!(legacy.get("margin").is_none(), "旧 payload 没有 margin");
        assert!(
            legacy.get("ambiguous").is_none(),
            "旧 payload 没有 ambiguous"
        );
    }

    #[test]
    fn fallback_collection_skips_failures_and_marks_miss() {
        let results = vec![
            textsource::Fallback::Failed("MB 繁忙".into()),
            textsource::Fallback::NoHit,
            textsource::Fallback::Hit(hit("qq", "晴天", "周杰伦", false)),
        ];
        let hits = collect_fallback_hits(results, true);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].fingerprint_miss);
        assert_eq!(hits[0].source, "qq");
    }

    #[test]
    fn no_hits_are_noop_with_fingerprint_miss_marker() {
        let out = outcome_from_hits(
            &local(),
            Vec::new(),
            Some("AcoustID 没有匹配结果，已转文本召回".into()),
            true,
        );
        assert!(out.ok, "没有匹配不是查询失败");
        assert!(out.proposals.is_empty());
        assert!(out.fingerprint_miss);
        assert_eq!(proposal_status(&out.to_payload()), "noop");
    }

    #[test]
    fn noop_payload_carries_fingerprint_miss_marker() {
        let out = outcome_from_hits(
            &local(),
            Vec::new(),
            Some("AcoustID 没有匹配结果，已转文本召回".into()),
            true,
        );
        let payload = out.to_payload();
        assert_eq!(payload["fingerprint_miss"], true);
        assert_eq!(proposal_status(&payload), "noop");
    }

    #[test]
    fn acoustid_error_kind_separates_faults_from_no_match_and_preconditions() {
        use AcoustidErrorKind::*;
        let quota = acoustid::LookupError::from(acoustid::AcquireError::QuotaExceeded {
            used: 100_000,
            limit: 100_000,
        });
        assert_eq!(acoustid_error_kind(&quota), Fault);
        assert!(quota.is_quota_exceeded());
        assert_eq!(acoustid_error_kind(&"远程证书错误：连接超时".into()), Fault);
        assert_eq!(
            acoustid_error_kind(&"AcoustID 没有匹配结果（已缓存）".into()),
            NoMatch
        );
        assert_eq!(
            acoustid_error_kind(&"AcoustID 返回了空结果".into()),
            NoMatch
        );
        assert_eq!(acoustid_error_kind(&"AcoustID 未启用".into()), Unavailable);
        assert_eq!(
            acoustid_error_kind(&"这首还没有 Chromaprint 指纹".into()),
            Unavailable
        );
    }

    #[test]
    fn reworded_quota_error_still_maps_to_429_at_both_sites() {
        // 文案被改写后不再含「太频繁 / 上限」，但类型位仍是配额耗尽。
        let e = acoustid::LookupError::for_test(
            "AcoustID quota exhausted (wording intentionally reworded)",
            true,
        );
        let msg = e.to_string();
        assert!(e.is_quota_exceeded());
        assert!(!msg.contains("太频繁") && !msg.contains("上限"));

        let (propose_code, propose_reason) = propose_error_status(&e);
        assert_eq!(propose_code, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(propose_reason, "rate_limited");
        assert_eq!(lookup_error_status(&e), StatusCode::TOO_MANY_REQUESTS);
    }

    #[test]
    fn rate_limited_maps_to_429_at_both_sites() {
        // 本地 3 req/s 限流与配额耗尽同属“请求过多”：即使文案未含“上限”，也必须返回 429。
        let e = acoustid::LookupError::from(acoustid::AcquireError::RateLimited);
        assert!(!e.is_quota_exceeded());
        assert_eq!(e.to_string(), "请求太频繁（限 3 次/秒），请稍后再试");

        let (propose_code, propose_reason) = propose_error_status(&e);
        assert_eq!(propose_code, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(propose_reason, "rate_limited");
        assert_eq!(lookup_error_status(&e), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(acoustid_error_kind(&e), AcoustidErrorKind::Fault);
    }

    #[test]
    fn benign_acoustid_condition_still_uses_text_recall() {
        let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
        // 默认配置未启用 AcoustID：这不是配额/源故障，仍应文本召回而不是记 failed。
        match propose_one_core(&conn, 1, 0.85, false) {
            Ok(out) => assert!(
                out.reason
                    .as_deref()
                    .is_some_and(|r| r.contains("已转文本召回")),
                "应保留文本召回原因：{:?}",
                out.reason
            ),
            Err(e) => panic!("配置缺失不是源故障，不应抛给 worker：{e}"),
        }
    }

    #[test]
    fn recheck_selects_from_proposal_table_not_legacy_preference() {
        let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/x')",
            [],
        )
        .unwrap();
        for id in 1..=6 {
            conn.execute(
                "INSERT INTO track (id, library_id, path_key, rel_path) VALUES (?1, 1, ?2, ?2)",
                params![id, format!("t{id}.mp3")],
            )
            .unwrap();
        }
        // 6 号没有 chromaprint 指纹，重查队里不该出现
        for id in 1..=5 {
            conn.execute(
                "INSERT INTO fingerprint (track_id, kind, fp) VALUES (?1, 'chromaprint', 'fp')",
                params![id],
            )
            .unwrap();
        }
        // 旧 preference key 说 1/2/5 已经成功过；新表才是当前事实来源
        for id in [1, 2, 5] {
            conn.execute(
                "INSERT INTO preference (key, value) VALUES (?1, '{\"ok\":true}')",
                params![format!("scrape.prop.{id}")],
            )
            .unwrap();
        }
        // 1 已有结论；2 是未重排过的指纹 miss；3 已重排过一次；4 失败待重试；5 无记录
        conn.execute(
            "INSERT INTO scrape_proposal (track_id, status, payload, fp_miss_retried) VALUES
             (1, 'accepted', '{}', 0),
             (2, 'noop', '{\"fingerprint_miss\":true}', 0),
             (3, 'noop', '{\"fingerprint_miss\":true}', 1),
             (4, 'failed', '{}', 0)",
            [],
        )
        .unwrap();

        assert_eq!(
            recheck_todo_ids(&conn).unwrap(),
            vec![2, 4, 5],
            "只按 scrape_proposal 当前状态选队，旧 preference key 不得影响，且指纹 miss 只重排一次"
        );
    }

    /// F60-1 / #192：源繁忙时 recheck 把曲目留在 pending（payload error=true、空 proposals），
    /// 这些曲目必须还能被重查选队捞回来；带真实建议的 pending 已有结论，不能被重查覆盖。
    #[test]
    fn recheck_includes_busy_pending_but_excludes_pending_with_proposals() {
        let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/x')",
            [],
        )
        .unwrap();
        for id in 1..=4 {
            conn.execute(
                "INSERT INTO track (id, library_id, path_key, rel_path) VALUES (?1, 1, ?2, ?2)",
                params![id, format!("t{id}.mp3")],
            )
            .unwrap();
        }
        // 4 号无 chromaprint 指纹：新增的 pending 分支也不能绕过指纹 INNER JOIN
        for id in 1..=3 {
            conn.execute(
                "INSERT INTO fingerprint (track_id, kind, fp) VALUES (?1, 'chromaprint', 'fp')",
                params![id],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO scrape_proposal (track_id, status, payload, fp_miss_retried) VALUES
              (1, 'pending', '{\"ok\":false,\"error\":true,\"proposals\":[],\"reason\":\"源繁忙\",\"retryable\":true}', 0),
              (2, 'pending', '{\"ok\":false,\"proposals\":[{\"field\":\"title\",\"from\":\"A\",\"to\":\"B\"}]}', 0),
              (3, 'pending', '{\"ok\":false,\"error\":true,\"proposals\":[{\"field\":\"artist\",\"from\":\"A\",\"to\":\"B\"}]}', 0),
              (4, 'pending', '{\"ok\":false,\"error\":true,\"proposals\":[],\"retryable\":true}', 0)",
            [],
        )
        .unwrap();

        assert_eq!(
            recheck_todo_ids(&conn).unwrap(),
            vec![1],
            "繁忙后留下的 pending（error=true + 空 proposals）应进重查队；带建议的 pending 与无指纹曲目不得进队"
        );
    }

    /// F-60-2 / issue #256：recheck 的 failed 分支必须与刮削 worker 选队同口径
    /// （lib.rs：retry_count < 5 AND next_retry_at <= unixepoch()）——退避窗口内
    /// 或重试次数已耗尽的 failed 提案不得再派发，否则 recheck 会绕过 worker 的
    /// 退避、白耗配额。
    #[test]
    fn recheck_respects_failed_backoff_window_like_scrape_worker() {
        let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/x')",
            [],
        )
        .unwrap();
        for id in 1..=5 {
            conn.execute(
                "INSERT INTO track (id, library_id, path_key, rel_path) VALUES (?1, 1, ?2, ?2)",
                params![id, format!("t{id}.mp3")],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO fingerprint (track_id, kind, fp) VALUES (?1, 'chromaprint', 'fp')",
                params![id],
            )
            .unwrap();
        }
        // 1 到期失败→进队；2 重试次数耗尽→不进；3 退避窗口未到→不进；
        // 4 次数用满但时间到→不进；5 次数未满且刚过退避时间→进队。
        conn.execute(
            "INSERT INTO scrape_proposal
                (track_id, status, score, payload, retry_count, next_retry_at, fp_miss_retried, updated_at)
             VALUES
                (1, 'failed', 0.0, '{}', 0, 0, 0, unixepoch()),
                (2, 'failed', 0.0, '{}', 5, 0, 0, unixepoch()),
                (3, 'failed', 0.0, '{}', 2, unixepoch() + 3600, 0, unixepoch()),
                (4, 'failed', 0.0, '{}', 6, unixepoch() - 10, 0, unixepoch()),
                (5, 'failed', 0.0, '{}', 4, unixepoch() - 10, 0, unixepoch())",
            [],
        )
        .unwrap();

        assert_eq!(
            recheck_todo_ids(&conn).unwrap(),
            vec![1, 5],
            "只有 retry_count < 5 且 next_retry_at <= unixepoch() 的 failed 提案才进重查队"
        );
    }

    /// #574 / ADR-0003：`apply_all` 只写库（ADR-0001），只读挂载下**放行**。
    ///
    /// 原来这条用例锁的是「只读下 403」。按 ADR-0003 的判据（不会写音频文件 →
    /// 放行），批量接受必须与单首接受同一档，否则就是「同一语义分两档」：
    /// 所以这里改成——请求被受理、排 job、提案状态在**库**里变成 accepted，
    /// 而音频文件一个字节都没动。
    ///
    /// 库里预置了会被 L1 补空写入的 pending 提案：闸门若还在，断言会真的变红，
    /// 而不是因「没有待处理建议」提前返回造成假绿。
    #[tokio::test]
    async fn apply_all_in_read_only_mode_accepts_in_db_without_touching_files() {
        use axum::body::to_bytes;

        // 先解除外部 MT_NO_WORKERS 抑制，闸门若被移除，后台 worker 必须真的排 job；
        // 守卫随测试结束恢复环境。
        let _no_workers = NoWorkersGuard::install().await;

        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("mt-applyall-readonly-{}-{seq}", std::process::id()));
        let _dir_guard = DirGuard::install(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let db_path = dir.join("t.db");
        let conn = mt_db::open_migrated(&db_path).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/music')",
            [],
        )
        .unwrap();
        for id in 1..=2i64 {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, cover_at)
                 VALUES (?1, 1, ?2, ?2, 1)",
                params![id, format!("t{id}.mp3")],
            )
            .unwrap();
        }
        // 1 号 pending 且 title 为空：没有只读闸门时会被 L1 补空写成 accepted。
        conn.execute(
            "INSERT INTO scrape_proposal
                (track_id, status, score, payload, retry_count, next_retry_at, fp_miss_retried, updated_at)
             VALUES (1, 'pending', 1.0, ?1, 0, 0, 0, unixepoch())",
            params![
                serde_json::json!({
                    "ok": false,
                    "proposals": [{"field": "title", "from": null, "to": "晴天", "source": "qq"}],
                    "score": 1.0,
                })
                .to_string()
            ],
        )
        .unwrap();
        // 2 号已有结论：只读请求不能把任何一行状态改掉。
        conn.execute(
            "INSERT INTO scrape_proposal
                (track_id, status, score, payload, retry_count, next_retry_at, fp_miss_retried, updated_at)
             VALUES (2, 'accepted', 1.0,
                     '{\"ok\":true,\"proposals\":[],\"accepted\":true}', 0, 0, 0, unixepoch())",
            [],
        )
        .unwrap();

        let db = std::sync::Arc::new(std::sync::Mutex::new(conn));
        let st = AppState {
            data_dir: dir.clone(),
            db_path,
            music_dir: None,
            read_only: true,
            db: db.clone(),
            auth: std::sync::Arc::new(crate::auth::Auth::new(None, None, true)),
            jobs: crate::jobs::JobHub::new(db.clone()),
            cancel: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        };

        fn statuses(
            db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
        ) -> Vec<(i64, String)> {
            let conn = db.lock().unwrap_or_else(|e| e.into_inner());
            let mut stmt = conn
                .prepare("SELECT track_id, status FROM scrape_proposal ORDER BY track_id")
                .unwrap();
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        }

        let before = statuses(&st.db);
        let res = api_scrape_apply_all(State(st.clone())).await;
        let status = res.status();
        let body = to_bytes(res.into_body(), 1_000_000).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(body.as_ref()).unwrap();

        assert_eq!(status, StatusCode::OK, "只读挂载下批量接受应被受理");
        assert_eq!(json["queued"], 1, "一条 pending 提案应被排队");

        // 后台 job 必须真的排上并跑完（判据是 job 终态，不是「有没有 job 行」）。
        let mut job_status = String::new();
        for _ in 0..250 {
            job_status = {
                let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
                conn.query_row(
                    "SELECT status FROM job WHERE kind='scrape-apply' ORDER BY id DESC LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .unwrap_or_default()
            };
            if job_status == "done" || job_status == "failed" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(job_status, "done", "scrape-apply job 必须真的排上并跑完");

        let after = statuses(&st.db);
        assert_eq!(
            after
                .iter()
                .find(|(id, _)| *id == 1)
                .map(|(_, s)| s.clone()),
            Some("accepted".to_string()),
            "只读挂载下 pending 提案应被接受（只写库），实际 {after:?}"
        );
        // 2 号已有结论：不该被这次请求改掉。
        assert_eq!(
            after
                .iter()
                .find(|(id, _)| *id == 2)
                .map(|(_, s)| s.clone()),
            before
                .iter()
                .find(|(id, _)| *id == 2)
                .map(|(_, s)| s.clone()),
            "已有结论的行不该被改"
        );
        // 音频文件一个字节都没动：只读挂载唯一做不到的就是让改动落到文件上。
        assert!(!dir.join("t1.mp3").exists(), "只读挂载下不得写音频文件");
    }

    /// #106 AC2（只读语义）：`api_scrape_batch` 按设计不写库 —— 函数体从不读
    /// `st.read_only`，也不落任何表。本用例证明它真正做的事：在 `read_only=true`
    /// 的 AppState 下，这条**只读路径**仍能返回提案，且全库（schema 驱动逐表
    /// 校验和）与 sidecar 字节都不变。「只读下写路径 403」由
    /// `file_writing_handlers_still_forbidden_in_read_only_mode` 锁定，
    /// 这里不重复造用例。
    ///
    /// 全程离线：只开本地 `.mt.json`，关掉 AcoustID / MusicBrainz / QQ / 网易云。
    #[tokio::test]
    async fn batch_propose_writes_nothing_and_still_returns_proposals() {
        use axum::body::to_bytes;

        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "mt-scrape-batch-readonly-{}-{seq}",
            std::process::id()
        ));
        let _dir_guard = DirGuard::install(&dir);
        let music = dir.join("music");
        std::fs::create_dir_all(&music).unwrap();
        // 本地 sidecar 是唯一允许的证据源：提案由它生成，不依赖外网。
        let sidecar = music.join(".mt.json");
        std::fs::write(
            &sidecar,
            serde_json::json!({
                "title": "晴天 (Live)",
                "artist": "周杰伦",
                "album": "叶惠美",
                "year": 2004,
                "track_no": 3,
            })
            .to_string(),
        )
        .unwrap();
        let sidecar_before = std::fs::read(&sidecar).unwrap();

        let db_path = dir.join("t.db");
        let conn = mt_db::open_migrated(&db_path).unwrap();
        // 关掉所有出网源，只留本地 sidecar。
        let mut sources = crate::sources::defaults();
        for s in &mut sources {
            if s.id == "musicbrainz" {
                s.enabled = false;
            }
        }
        crate::sources::save(&conn, &sources).unwrap();
        for key in ["qq.fallback", "netease.fallback", "acoustid.enabled"] {
            config::save(&conn, key, Some("0")).unwrap();
        }
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', ?1)",
            params![music.to_string_lossy()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (1, 1, 'a.mp3', 'a.mp3')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag (track_id, title, artist, album) VALUES (1, '晴天', '周杰伦', '叶惠美')",
            [],
        )
        .unwrap();

        let db = std::sync::Arc::new(std::sync::Mutex::new(conn));
        let st = AppState {
            data_dir: dir.clone(),
            db_path,
            music_dir: None,
            read_only: true,
            db: db.clone(),
            auth: std::sync::Arc::new(crate::auth::Auth::new(None, None, true)),
            jobs: crate::jobs::JobHub::new(db.clone()),
            cancel: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        };

        let before = full_db_snapshot(&st.db);
        let res = api_scrape_batch(
            State(st.clone()),
            Json(BatchProposeReq {
                track_ids: vec![1],
                min_score: Some(0.85),
            }),
        )
        .await;
        assert_eq!(
            res.status(),
            StatusCode::OK,
            "read_only 状态不应误伤这条只读的批量提案路径"
        );
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 1_000_000).await.unwrap()).unwrap();
        let items = body["items"].as_array().expect("应返回 items 数组");
        assert_eq!(items.len(), 1, "输入 1 首就要有 1 条结果：{body}");
        let item = &items[0];
        assert_eq!(item["track_id"], 1, "失败/空结果也必须保留输入曲目：{body}");
        let proposals = item["proposals"].as_array().expect("proposals 应为数组");
        assert!(
            proposals
                .iter()
                .any(|p| p["field"] == "title" && p["to"] == "晴天 (Live)"),
            "只读模式仍要产出提案：{item}"
        );

        assert_eq!(
            full_db_snapshot(&st.db),
            before,
            "批量提案不得写任何表（逐表 count+校验和都不许变）"
        );
        assert_eq!(
            std::fs::read(&sidecar).unwrap(),
            sidecar_before,
            "只读刮削不得改动本地 sidecar（前后字节比对）"
        );
    }

    /// 回归证明（issue #264 / PR234-L1）：在尾部手工清理之前 panic 的 unwind 路径上，
    /// 临时目录也必须被删除；否则断言失败会留下目录和未关闭的 DB 句柄，污染后续测试。
    /// 本用例只制造 panic 并观察目录，不触碰任何写入闸门语义。
    #[test]
    fn temp_dir_guard_removes_dir_on_panic_before_tail_cleanup() {
        static PROOF_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = PROOF_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "mt-applyall-raii-proof-{}-{seq}",
            std::process::id()
        ));

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = DirGuard::install(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            // 模拟真实用例：目录里持有打开的 DB 句柄，unwind 时先于 guard 析构。
            let _conn = mt_db::open_migrated(dir.join("t.db")).unwrap();
            assert!(dir.exists(), "前置条件：临时目录已创建");
            panic!("injected panic before tail cleanup");
        }));
        assert!(result.is_err(), "proof test 必须真的 panic");
        assert!(
            !dir.exists(),
            "panic unwind 必须删除临时目录，实际仍存在: {}",
            dir.display()
        );
    }

    /// #536 第 4 条：「已处理」只取最新 200 条且没有分页 —— 更早的处理记录在界面上
    /// 永远看不到。客户端硬编码 `limit: 200`，而后端把 limit 夹到 200 且**没有 offset**，
    /// 所以这不是「前端懒得翻页」，是接口根本翻不动。
    ///
    /// oracle 全走真实 handler + 真实 SQLite：插 250 条已处理记录（`updated_at` = 曲目 id，
    /// 于是排序确定），断言
    /// (a) 第一页拿不到最早那条（用户当前的真实处境）；
    /// (b) `offset` 能真的翻到它（本轮修的东西）；
    /// (c) 两页拼起来正好是全量、没有重复（分页不重叠不漏）；
    /// (d) `total` 始终是全量计数，与 offset 无关（前端据此算「还有更多」）。
    #[tokio::test]
    async fn resolved_list_pages_past_the_200_row_window() {
        use crate::api_scrape_resolved;
        use axum::body::to_bytes;

        static PAGING_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

        const N: i64 = 250;

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = PAGING_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "mt-resolved-paging-{}-{nanos}-{seq}",
            std::process::id()
        ));
        let _dir_guard = DirGuard::install(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("t.db");
        let conn = mt_db::open_migrated(&db_path).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/music')",
            [],
        )
        .unwrap();
        for id in 1..=N {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, cover_at)
                 VALUES (?1, 1, ?2, ?2, 1)",
                params![id, format!("p{id}.mp3")],
            )
            .unwrap();
            // updated_at = id ⇒ `ORDER BY updated_at DESC, track_id DESC` 等价于 id 降序
            conn.execute(
                "INSERT INTO scrape_proposal
                    (track_id, status, score, payload, retry_count, next_retry_at, fp_miss_retried, updated_at)
                 VALUES (?1, 'dismissed', 0.9, ?2, 0, 0, 0, ?1)",
                params![
                    id,
                    serde_json::json!({
                        "ok": true,
                        "proposals": [{"field": "title", "from": null, "to": format!("新标题{id}"), "source": "qq"}],
                        "score": 0.9,
                        "reason": "文本召回",
                    })
                    .to_string()
                ],
            )
            .unwrap();
        }
        let db = std::sync::Arc::new(std::sync::Mutex::new(conn));
        let st = AppState {
            data_dir: dir.clone(),
            db_path,
            music_dir: None,
            read_only: false,
            db: db.clone(),
            auth: std::sync::Arc::new(crate::auth::Auth::new(None, None, false)),
            jobs: crate::jobs::JobHub::new(db),
            cancel: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        };

        /// 打一次真实 handler，返回 (曲目 id 列表, total)
        async fn page(st: &AppState, limit: i64, offset: Option<i64>) -> (Vec<i64>, i64) {
            let res = api_scrape_resolved(
                State(st.clone()),
                Query(ResolvedQuery {
                    limit: Some(limit),
                    offset,
                }),
            )
            .await;
            let bytes = to_bytes(res.into_body(), 4_000_000).await.unwrap();
            let v: serde_json::Value = serde_json::from_slice(bytes.as_ref()).unwrap();
            let ids = v["items"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|it| it["track_id"].as_i64())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            (ids, v["total"].as_i64().unwrap_or(-1))
        }

        // —— 第一页：最新的 200 条 ——
        let (first, first_total) = page(&st, 200, None).await;
        assert_eq!(first.len(), 200, "limit=200 应取满一页");
        assert_eq!(first_total, N, "total 必须是全量计数");
        assert_eq!(first[0], N, "按 updated_at 降序，第一条应是最新处理的曲目");
        assert!(
            !first.contains(&1),
            "最早那条落在 200 行窗口之外 —— 这正是用户「更早的记录看不到」的处境"
        );

        // —— 第二页：正是本轮新开的 offset 通道 ——
        let (second, second_total) = page(&st, 200, Some(200)).await;
        assert_eq!(
            second.len(),
            (N - 200) as usize,
            "offset=200 应取到剩下的 50 条"
        );
        assert_eq!(
            second_total, N,
            "total 与 offset 无关，否则前端算不出「还有更多」"
        );
        assert!(
            second.contains(&1),
            "offset 必须真的翻过 200 行窗口 —— 最早那条要能被看到"
        );

        // —— 两页拼起来 = 全量，不重叠不遗漏 ——
        let mut seen: Vec<i64> = first.iter().chain(second.iter()).copied().collect();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(
            seen.len(),
            N as usize,
            "两页必须恰好覆盖全量（既不重复也不漏）"
        );
        assert_eq!(seen.first(), Some(&1));
        assert_eq!(seen.last(), Some(&N));
    }

    /// #493 验收 2 后半：「已处理」里被**忽略**的建议能放回复核队列（可恢复），
    /// 已写库 / 已写盘的不能 —— 那类翻回 pending 只会让队列重新显示一条过期的
    /// diff（原值已经等于新值），回退必须走单曲页的版本链。
    ///
    /// oracle 全部走真实 handler + 真实 SQLite：
    /// - 恢复后 `/api/scrape/proposals` 重新包含它，`/api/scrape/resolved` 不再包含它
    ///   （用户可见行为：它回到了待确认队列）；
    /// - 已接受的照旧 resolved，恢复请求得 409 + `reason=already_resolved`；
    /// - 只读挂载下 403 且状态不变（只读闸门不能被这条新路由绕过）。
    #[tokio::test]
    async fn restore_requeues_dismissed_only_and_never_reopens_written_tags() {
        use crate::{
            api_scrape_dismiss, api_scrape_mark_accepted, api_scrape_proposals,
            api_scrape_resolved, api_scrape_restore,
        };
        use axum::body::to_bytes;

        static RESTORE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

        struct H {
            _dir_guard: DirGuard,
            st: AppState,
        }

        fn harness() -> H {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let seq = RESTORE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("mt-restore-{}-{nanos}-{seq}", std::process::id()));
            let dir_guard = DirGuard::install(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let db_path = dir.join("t.db");
            let conn = mt_db::open_migrated(&db_path).unwrap();
            conn.execute(
                "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/music')",
                [],
            )
            .unwrap();
            // 3 首曲目各自一条待确认建议（payload 里带 1 条字段提案）
            for id in 1..=3 {
                conn.execute(
                    "INSERT INTO track (id, library_id, rel_path, path_key, cover_at)
                     VALUES (?1, 1, ?2, ?2, 1)",
                    params![id, format!("a{id}.mp3")],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO scrape_proposal
                        (track_id, status, score, payload, retry_count, next_retry_at, fp_miss_retried, updated_at)
                     VALUES (?1, 'pending', 0.9, ?2, 0, 0, 0, unixepoch())",
                    params![
                        id,
                        serde_json::json!({
                            "ok": true,
                            "proposals": [{"field": "title", "from": null, "to": format!("新标题{id}"), "source": "qq"}],
                            "score": 0.9,
                            "reason": "文本召回",
                        })
                        .to_string()
                    ],
                )
                .unwrap();
            }
            let db = std::sync::Arc::new(std::sync::Mutex::new(conn));
            let st = AppState {
                data_dir: dir.clone(),
                db_path,
                music_dir: None,
                read_only: false,
                db: db.clone(),
                auth: std::sync::Arc::new(crate::auth::Auth::new(None, None, false)),
                jobs: crate::jobs::JobHub::new(db),
                cancel: std::sync::Arc::new(
                    std::sync::Mutex::new(std::collections::HashMap::new()),
                ),
            };
            H {
                _dir_guard: dir_guard,
                st,
            }
        }

        async fn body_json(res: axum::response::Response) -> serde_json::Value {
            let bytes = to_bytes(res.into_body(), 1_000_000).await.unwrap();
            serde_json::from_slice(bytes.as_ref()).unwrap()
        }

        fn status(
            db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
            track_id: i64,
        ) -> String {
            db.lock()
                .unwrap_or_else(|e| e.into_inner())
                .query_row(
                    "SELECT status FROM scrape_proposal WHERE track_id = ?1",
                    params![track_id],
                    |r| r.get(0),
                )
                .unwrap()
        }

        /// `/api/scrape/proposals` 里出现的曲目 id（= 「待确认队列」这一侧的观察点）
        async fn queued_ids(st: &AppState) -> Vec<i64> {
            let res = api_scrape_proposals(
                State(st.clone()),
                Query(ProposalsQuery {
                    limit: Some(50),
                    offset: None,
                    track_id: None,
                    group_by: None,
                }),
            )
            .await;
            body_json(res).await["items"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|it| it["track_id"].as_i64())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        }

        /// `/api/scrape/resolved` 里出现的曲目 id（= 「已处理」这一侧的观察点）
        async fn resolved_ids(st: &AppState) -> Vec<i64> {
            let res = api_scrape_resolved(
                State(st.clone()),
                Query(ResolvedQuery {
                    limit: Some(50),
                    offset: None,
                }),
            )
            .await;
            body_json(res).await["items"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|it| it["track_id"].as_i64())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        }

        let h = harness();

        // —— 前置：曲目 1 被忽略、曲目 2 被接受（都走真实 handler）——
        api_scrape_dismiss(State(h.st.clone()), Json(DismissReq { track_id: 1 })).await;
        api_scrape_mark_accepted(
            State(h.st.clone()),
            Json(serde_json::json!({ "track_id": 2 })),
        )
        .await;
        assert_eq!(status(&h.st.db, 1), "dismissed");
        assert_eq!(status(&h.st.db, 2), "accepted");
        assert!(
            resolved_ids(&h.st).await.contains(&1) && resolved_ids(&h.st).await.contains(&2),
            "处理过的两项都必须能从已处理列表里回看"
        );
        assert!(
            !queued_ids(&h.st).await.contains(&1),
            "前置条件：忽略掉的项已不在待确认队列里"
        );

        // —— 忽略 → 恢复：真的回到待确认队列 ——
        let res = api_scrape_restore(State(h.st.clone()), Json(DismissReq { track_id: 1 })).await;
        let body = body_json(res).await;
        assert_eq!(body["ok"], true);
        assert_eq!(body["restored"], true, "忽略是可逆的，必须真恢复");
        assert_eq!(status(&h.st.db, 1), "pending");
        assert!(
            queued_ids(&h.st).await.contains(&1),
            "恢复后必须重新出现在待确认队列（用户可见行为）"
        );
        assert!(
            !resolved_ids(&h.st).await.contains(&1),
            "恢复后不应继续留在已处理列表"
        );

        // —— 已接受 → 拒绝恢复：不能给一条过期的 diff ——
        let res = api_scrape_restore(State(h.st.clone()), Json(DismissReq { track_id: 2 })).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        let body = body_json(res).await;
        assert_eq!(body["ok"], false);
        assert_eq!(body["reason"], "already_resolved");
        assert_eq!(body["resolved_as"], "accepted");
        assert_eq!(status(&h.st.db, 2), "accepted", "被拒绝时状态不能变");
        assert!(resolved_ids(&h.st).await.contains(&2));

        // —— 幂等：本来就在待确认队列里，不算错也不谎报恢复 ——
        let res = api_scrape_restore(State(h.st.clone()), Json(DismissReq { track_id: 3 })).await;
        let body = body_json(res).await;
        assert_eq!(body["ok"], true);
        assert_eq!(
            body["restored"], false,
            "本来就是 pending，不能说「恢复了」"
        );

        // —— 库里没有这条建议：404，不要假装成功 ——
        let res = api_scrape_restore(State(h.st.clone()), Json(DismissReq { track_id: 999 })).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);

        // —— 只读挂载：恢复照样成功（#313 / ADR-0003）——
        // 恢复只把建议行从 dismissed 翻回 pending，标签与音频文件一个都不碰，
        // 所以它不属于「只读只拦文件写入」要拦的那一类。同一页的 dismiss 也没有闸门，
        // 两者口径必须一致：否则只读挂载下能忽略、却不能撤销忽略。
        api_scrape_dismiss(State(h.st.clone()), Json(DismissReq { track_id: 1 })).await;
        assert_eq!(status(&h.st.db, 1), "dismissed");
        let ro = AppState {
            read_only: true,
            ..h.st.clone()
        };
        let res = api_scrape_restore(State(ro), Json(DismissReq { track_id: 1 })).await;
        assert_eq!(
            res.status(),
            StatusCode::OK,
            "只读挂载下恢复不是文件写入，不得 403"
        );
        assert_eq!(
            status(&h.st.db, 1),
            "pending",
            "只读挂载下恢复必须真的生效（与 dismiss 同口径）"
        );
        assert!(
            queued_ids(&h.st).await.contains(&1),
            "恢复后必须回到待确认队列"
        );

        // —— 只读挂载下的 already_resolved 守卫不能被门闩的移除带偏 ——
        // 去掉 403 之后，这条守卫成了只读路径上唯一还要拦住「已接受/已写盘」的东西：
        // 若只读时放它过去，队列里就会出现一条原值已等于新值的过期 diff。
        let ro2 = AppState {
            read_only: true,
            ..h.st.clone()
        };
        let res = api_scrape_restore(State(ro2), Json(DismissReq { track_id: 2 })).await;
        assert_eq!(
            res.status(),
            StatusCode::CONFLICT,
            "只读挂载下已接受的项同样不能翻回队列"
        );
        let body = body_json(res).await;
        assert_eq!(body["reason"], "already_resolved");
        assert_eq!(status(&h.st.db, 2), "accepted", "被拒绝时状态不能变");
    }

    /// #839：复核队列的风险分要把 payload 的 `ambiguous` 算进去。
    ///
    /// 两首同 score（0.9）、同一条「qq 填空」建议 —— 风险分的其它三项完全相同，
    /// 只有 2 号的 payload 标了 `ambiguous=true`（`from: null` 所以不是覆盖，
    /// 没有多源冲突）。判据若还写死 `false`，两者风险相等、队列按 track_id 排，
    /// 歧义那条会被排到后面。
    #[tokio::test]
    async fn proposals_risk_counts_ambiguous_from_payload() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("mt-839-ambig-{}-{nanos}", std::process::id()));
        let _dir_guard = DirGuard::install(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("t.db");
        let conn = mt_db::open_migrated(&db_path).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
            [],
        )
        .unwrap();
        for id in 1..=2i64 {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (?1, 1, ?2, ?2)",
                rusqlite::params![id, format!("t{id}.flac")],
            )
            .unwrap();
        }
        // 1 号：payload 里根本没有 ambiguous 键（旧 payload）
        conn.execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'pending', 0.9, ?1, 0)",
            rusqlite::params![
                r#"{"ok":true,"proposals":[{"field":"title","from":null,"to":"晴天","source":"qq"}]}"#
            ],
        )
        .unwrap();
        // 2 号：同样的提案，只多了 ambiguous=true
        conn.execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (2, 'pending', 0.9, ?1, 0)",
            rusqlite::params![
                r#"{"ok":true,"ambiguous":true,"proposals":[{"field":"title","from":null,"to":"晴天","source":"qq"}]}"#
            ],
        )
        .unwrap();
        let db = std::sync::Arc::new(std::sync::Mutex::new(conn));
        let st = AppState {
            data_dir: dir.clone(),
            db_path,
            music_dir: None,
            read_only: false,
            db: db.clone(),
            auth: std::sync::Arc::new(crate::auth::Auth::new(None, None, false)),
            jobs: crate::jobs::JobHub::new(db),
            cancel: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        };

        let res = api_scrape_proposals(
            State(st),
            Query(ProposalsQuery {
                limit: Some(50),
                offset: None,
                track_id: None,
                group_by: None,
            }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(res.into_body(), 1_000_000)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(bytes.as_ref()).unwrap();
        let items = body["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        let item = |id: i64| {
            items
                .iter()
                .find(|it| it["track_id"].as_i64() == Some(id))
                .expect("队列里必须有这一首")
        };
        let plain = item(1)["risk"].as_f64().unwrap();
        let ambiguous = item(2)["risk"].as_f64().unwrap();
        assert!(
            (ambiguous - plain - 0.15).abs() < 1e-9,
            "歧义条目要比同条件的普通条目高 0.15：plain={plain} ambiguous={ambiguous}"
        );
        assert_eq!(item(2)["priority"], "P1", "0.31 应落到 P1：{items:?}");
        assert_eq!(item(1)["priority"], "P2", "0.16 仍是 P2：{items:?}");
        assert_eq!(items[0]["track_id"], 2, "歧义条目必须排在前面：{items:?}");
    }

    /// #842：复核队列条目要带「建议最后一次产出的时间」。
    ///
    /// 曲目详情页的「识别时间」原来写死 `—`，因为 `/api/scrape/proposals` 只读了
    /// `track_id/score/payload/risk`，没读建表就有的 `scrape_proposal.updated_at`。
    /// 这条用例用两个**不同**的固定时间戳播种，断言接口逐条原样返回 —— 返回常量、
    /// 返回 `now`、或漏掉字段，都会被这里打红。
    #[tokio::test]
    async fn proposals_expose_updated_at_of_each_row() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("mt-842-rec-at-{}-{nanos}", std::process::id()));
        let _dir_guard = DirGuard::install(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("t.db");
        let conn = mt_db::open_migrated(&db_path).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
            [],
        )
        .unwrap();
        // 同一份 payload、同一 score，只有时间戳不同（逼接口逐行取值，而不是抄一个常量）。
        let seeded = [(1i64, 1_700_000_000i64), (2i64, 1_760_000_000i64)];
        for (id, ts) in seeded {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (?1, 1, ?2, ?2)",
                rusqlite::params![id, format!("t{id}.flac")],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (?1, 'pending', 0.9, ?2, ?3)",
                rusqlite::params![
                    id,
                    r#"{"ok":true,"proposals":[{"field":"title","from":null,"to":"晴天","source":"qq"}]}"#,
                    ts
                ],
            )
            .unwrap();
        }
        let db = std::sync::Arc::new(std::sync::Mutex::new(conn));
        let st = AppState {
            data_dir: dir.clone(),
            db_path,
            music_dir: None,
            read_only: false,
            db: db.clone(),
            auth: std::sync::Arc::new(crate::auth::Auth::new(None, None, false)),
            jobs: crate::jobs::JobHub::new(db),
            cancel: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        };

        let res = api_scrape_proposals(
            State(st),
            Query(ProposalsQuery {
                limit: Some(50),
                offset: None,
                track_id: None,
                group_by: None,
            }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(res.into_body(), 1_000_000)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(bytes.as_ref()).unwrap();
        let items = body["items"].as_array().unwrap();
        assert_eq!(items.len(), 2, "两首待确认都要在队列里：{items:?}");
        for (id, ts) in seeded {
            let item = items
                .iter()
                .find(|it| it["track_id"].as_i64() == Some(id))
                .expect("队列里必须有这一首");
            assert_eq!(
                item["updated_at"].as_i64(),
                Some(ts),
                "track {id} 的识别时间必须等于行里的 updated_at（epoch 秒）：{item:?}"
            );
        }
    }

    // ---- issue #105：批量刮削受控并行 ----

    /// 造一个「成功」的提议结果（字段多，写一处就够）。
    fn ok_outcome(score: f64) -> ProposeOutcome {
        ProposeOutcome {
            ok: true,
            score: Some(score),
            proposals: Vec::new(),
            evidence: Vec::new(),
            reason: None,
            fingerprint_miss: false,
            margin: None,
            ambiguous: None,
            top_score: None,
            second_score: None,
            known: None,
            field_confidence: None,
        }
    }

    /// #105 AC1：并发度可配置且有上限。
    ///
    /// 批量并发度复用「刮削线程数」（`scrape.threads`）：它本来就是 1–16 的硬边界，
    /// 填 1000 会被夹住——批量路径不能另开一个没有边界的口子。
    #[test]
    fn batch_concurrency_is_configurable_and_bounded() {
        let n = batch_concurrency();
        assert_eq!(
            n,
            crate::config::scrape_threads().max(1) as usize,
            "批量并发度必须来自配置的刮削线程数"
        );
        assert!(
            (1..=crate::config::SCRAPE_THREADS_MAX as usize).contains(&n),
            "批量并发度必须落在 1–16，实际 {n}"
        );
    }

    /// #105 AC3：单曲失败被隔离，不拖垮整批；结果按输入顺序。
    #[test]
    fn batch_parallel_keeps_order_and_isolates_failures() {
        let ids = vec![11i64, 22, 33, 44];
        let items = batch_propose_parallel_with(
            &ids,
            0.85,
            4,
            || Ok(mt_db::open_migrated(":memory:").expect("内存库应可迁移")),
            |_conn, ok_ids| ok_ids.iter().map(|_| Default::default()).collect(),
            |_conn, id, _min| {
                if id == 22 {
                    Err(format!("track {id} 刮削失败"))
                } else {
                    Ok(ok_outcome(0.9))
                }
            },
        );
        assert_eq!(items.len(), ids.len(), "每一首都要有一条结果");
        for (i, id) in ids.iter().enumerate() {
            assert_eq!(
                items[i]["track_id"].as_i64(),
                Some(*id),
                "第 {i} 项必须是 id {id}（结果按输入顺序）"
            );
        }
        assert_eq!(items[1]["ok"].as_bool(), Some(false));
        assert_eq!(items[1]["error"].as_bool(), Some(true));
        assert!(
            items[1]["reason"]
                .as_str()
                .unwrap_or_default()
                .contains("track 22"),
            "失败项要如实带原因：{}",
            items[1]
        );
        for i in [0usize, 2, 3] {
            assert_eq!(
                items[i]["ok"].as_bool(),
                Some(true),
                "第 {i} 项不该被别人的失败牵连：{}",
                items[i]
            );
        }
    }

    /// #105 AC1：并发有上限（同时在跑的活不得超过配置值），且上限 > 1 时**真的**并发。
    #[test]
    fn batch_parallel_respects_the_concurrency_cap() {
        let ids: Vec<i64> = (0..12).collect();
        let live = std::sync::atomic::AtomicUsize::new(0);
        let peak = std::sync::atomic::AtomicUsize::new(0);
        let items = batch_propose_parallel_with(
            &ids,
            0.85,
            3,
            || Ok(mt_db::open_migrated(":memory:").expect("内存库应可迁移")),
            |_conn, ok_ids| ok_ids.iter().map(|_| Default::default()).collect(),
            |_conn, _id, _min| {
                let now = live.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                peak.fetch_max(now, std::sync::atomic::Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(20));
                live.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                Ok(ok_outcome(0.9))
            },
        );
        assert_eq!(items.len(), ids.len(), "每一首都要有一条结果");
        let p = peak.load(std::sync::atomic::Ordering::SeqCst);
        assert!(p <= 3, "并发不得超过上限 3，实测峰值 {p}");
        assert!(
            p >= 2,
            "上限 3 时应当真的并发，实测峰值 {p}（否则上面那条只是「压根没并发」的假绿）"
        );
    }

    /// #105：并行结果必须与串行逐曲结果**完全一致**。
    ///
    /// 串行路径是这里的独立参照：并发的唯一区别必须是「更快」，不是「不一样」。
    /// （「批量与逐曲一致」是 #106 已有的口径，这里把它搬到并行路径上。）
    #[test]
    fn batch_parallel_results_match_the_serial_path() {
        let ids = vec![1i64, 2, 3, 4, 5];
        let propose =
            |_conn: &rusqlite::Connection, id: i64, _min: f64| -> Result<ProposeOutcome, String> {
                if id == 3 {
                    Err(format!("track {id} 刮削失败"))
                } else {
                    Ok(ok_outcome(0.5 + id as f64 * 0.01))
                }
            };
        let fetch = |_conn: &rusqlite::Connection, ok_ids: &[i64]| -> Vec<AlbumSources> {
            ok_ids.iter().map(|_| Default::default()).collect()
        };
        let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
        let serial = batch_propose_with(&conn, &ids, 0.85, fetch, propose);
        let parallel = batch_propose_parallel_with(
            &ids,
            0.85,
            4,
            || Ok(mt_db::open_migrated(":memory:").expect("内存库应可迁移")),
            fetch,
            propose,
        );
        assert_eq!(
            serial, parallel,
            "并行结果必须与串行逐项一致（并发只能更快，不能不一样）"
        );
    }

    /// #105 AC2：并发不得突破 MB 的全局 1 rps 预算（计数器 + 时间断言）。
    ///
    /// 4 路并发各发一次 MB 发行查询，走的是生产用的 `MusicBrainz::default()`——
    /// 它用的是**进程级共享**的限流器（MB 按 IP 1 req/s）。桩收到的请求之间必须
    /// 仍相隔 ≥1 秒：并发只让 AcoustID 与 MB 两个限流域重叠，
    /// 不会把 MB 的请求速率放大。
    #[test]
    fn batch_parallel_does_not_break_mb_one_request_per_second() {
        let stub = MbStub::start();
        let shared = MbStub::start();
        let _env = MbBaseEnvGuard::install(&shared.base);
        let _proxy = crate::tests::ProxyOverridesGuard::acquire();
        // 别的用例留下的进程级繁忙冷却会让请求在出网前直接失败 → 桩一个都收不到。
        clear_mb_cooldown();

        let ids = vec![1i64, 2, 3, 4];
        let _ = batch_propose_parallel_with(
            &ids,
            0.85,
            4, // 4 路并发
            || Ok(mt_db::open_migrated(":memory:").expect("内存库应可迁移")),
            |_conn, ok_ids| ok_ids.iter().map(|_| Default::default()).collect(),
            |_conn, id, _min| {
                // 覆盖是**线程局部**的（#422）：必须在本线程装，请求才打到本用例的桩。
                let _own = mt_sources::musicbrainz::BaseOverrideGuard::install(&stub.base);
                let q = mt_sources::musicbrainz::ReleaseQuery {
                    title: format!("专辑{id}"),
                    artist: Some("歌手".into()),
                };
                let _ = mt_sources::MusicBrainz::default().search_release(&q);
                Ok(ok_outcome(0.9))
            },
        );

        let times = stub.times();
        assert_eq!(
            times.len(),
            ids.len(),
            "每一路都要真的发出一次 MB 请求（否则下面的时间断言是真空的）"
        );
        for pair in times.windows(2) {
            let gap = pair[1].duration_since(pair[0]);
            assert!(
                gap >= std::time::Duration::from_millis(950),
                "MB 是按 IP 1 req/s：并发下两次请求只隔了 {gap:?}，速率被放大了"
            );
        }
    }

    // ---- #13 选项 1：运行时影子专辑级对齐（只记分歧，不改提案） ----

    /// 影子比对的确定性库：3 首同专辑（轨号 1–3）+ 1 首平铺（无专辑名）。
    /// 联网源显式关闭（与 `album_source_fixture_db` 同一手法），测试全程离线。
    ///
    /// `mode` 是识别模式（#15 AC1）：影子只在 `shadow` 档跑，
    /// 所以每个用例都要显式说清自己跑在哪一档。
    ///
    /// 只播种、不建库：既能喂 `:memory:`（`album_shadow_fixture_db`），
    /// 也能喂**文件库**（生产并行路径 `batch_propose_parallel_with` 的
    /// `open_conn` 每路各开一条连接，内存库拿不到同一份数据，见 #794）。
    fn seed_album_shadow_fixture(conn: &rusqlite::Connection, mode: &str) {
        config::save(conn, "recognize.mode", Some(mode)).unwrap();
        assert_eq!(
            config::recognize_mode(conn),
            mode,
            "识别模式必须按用例声明的档生效"
        );
        for (id, key) in [
            ("text-fallback", "scrape.text_fallback"),
            ("qq", "qq.fallback"),
            ("netease", "netease.fallback"),
        ] {
            config::save(conn, key, Some("0")).unwrap();
            assert_eq!(
                config::source_enabled(conn, id),
                Some(false),
                "{key} 必须显式关闭，测试不得触网"
            );
        }
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/x')",
            [],
        )
        .unwrap();
        for id in 1..=3i64 {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (?1, 1, ?2, ?2)",
                params![id, format!("t{id}.mp3")],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO tag (track_id, album, album_artist, artist, year, title, track_no)
                 VALUES (?1, '叶惠美', '周杰伦', '周杰伦', 2003, ?2, ?3)",
                params![id, format!("曲{id}"), id as i32],
            )
            .unwrap();
        }
        // 平铺库：没有专辑名、没有轨号 ⇒ 不参与影子比对。
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (4, 1, 'flat.mp3', 'flat.mp3')",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO tag (track_id, title) VALUES (4, '散曲')", [])
            .unwrap();
    }

    /// `:memory:` 版影子夹具（串行 `batch_propose_with` 用）。
    fn album_shadow_fixture_db(mode: &str) -> rusqlite::Connection {
        let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
        seed_album_shadow_fixture(&conn, mode);
        conn
    }

    /// 注入用的 Discogs 源结果：只带曲目表（详情里唯一与对齐有关的字段）。
    fn discogs_with_titles(titles: &[&str]) -> AlbumSources {
        AlbumSources {
            mb: None,
            dg: Some(discogssource::DiscogsInfo {
                release_id: "dg-1".into(),
                album: "叶惠美".into(),
                artist: Some("周杰伦".into()),
                year: Some(2003),
                label: None,
                catno: None,
                cover_url: None,
                track_count: Some(titles.len() as u32),
                track_titles: titles.iter().map(|s| s.to_string()).collect(),
                track_positions: (1..=titles.len())
                    .map(|i| Some(format!("1-{i:02}")))
                    .collect(),
                track_composers: Vec::new(),
                genres: Vec::new(),
                images: Vec::new(),
            }),
        }
    }

    /// 批量路径把影子报告贴到组内每首的 payload 上；平铺库与
    /// 「没有源曲目表」两种情况一律不产出 `album_shadow`。
    ///
    /// 跑在 `shadow` 档：影子只在这一档跑（#15 AC1）。
    #[test]
    fn batch_attaches_album_shadow_for_structured_group() {
        let conn = album_shadow_fixture_db("shadow");
        let ids = vec![1i64, 2, 3, 4];
        let propose = |conn: &rusqlite::Connection, id: i64, min: f64| {
            propose_one_core(conn, id, min, false).map_err(|e| e.to_string())
        };

        // 对照组：没有源曲目表（Discogs 不可用）⇒ 不该有 album_shadow。
        let plain = batch_propose_with(
            &conn,
            &ids,
            0.85,
            |_c, ok| ok.iter().map(|_| AlbumSources::default()).collect(),
            propose,
        );
        // 实验组：源曲目表把第 1 首排到最后 ⇒ 轨号整体错位。
        let shifted = batch_propose_with(
            &conn,
            &ids,
            0.85,
            |_c, ok| {
                ok.iter()
                    .map(|_| discogs_with_titles(&["曲2", "曲3", "曲1"]))
                    .collect()
            },
            propose,
        );

        assert!(
            plain.iter().all(|v| v.get("album_shadow").is_none()),
            "没有源曲目表时不得凭空产出影子报告：{plain:?}"
        );

        let with_shadow: Vec<&serde_json::Value> = shifted
            .iter()
            .filter(|v| v.get("album_shadow").is_some())
            .collect();
        assert_eq!(
            with_shadow.len(),
            3,
            "同专辑 3 首都要带上本组报告：{shifted:?}"
        );
        let report = &with_shadow[0]["album_shadow"];
        assert_eq!(report["tracks"], 3);
        assert_eq!(report["moved"], 3, "整体错位时三首都变：{report}");
        assert_eq!(report["unmatched"], 0);
        assert_eq!(report["changed"], 3);
        assert_eq!(report["album"], "叶惠美");
        assert!(
            report["samples"].as_array().is_some_and(|a| !a.is_empty()),
            "报告必须带样例，界面才能说「哪几条变了」：{report}"
        );

        // 平铺库那首（无专辑名）不参与。
        assert!(
            shifted[3].get("album_shadow").is_none(),
            "平铺库条目不得参与影子比对：{shifted:?}"
        );

        // 提案仍由专辑级来源照常合并（影子不是「拿影子报告顶掉提案」）。
        assert!(
            shifted[0]["proposals"]
                .as_array()
                .is_some_and(|a| !a.is_empty()),
            "专辑级提案必须在影子里照常产出：{shifted:?}"
        );
    }

    /// #792（#13 AC3）：识别模式开关真的决定影子跑不跑，而且**能切回去**。
    ///
    /// 三档的差别只有「跑不跑专辑级对齐」这一条，所以这里用同一批数据、
    /// 同一份源曲目表跑三次，只改 `recognize.mode`：
    ///
    /// 1. `legacy` ⇒ 响应里**没有** `album_shadow` 键（新规则不上线）；
    /// 2. `shadow` ⇒ 有，且 `moved` / `changed` 与夹具的「轨号整体错位」一致；
    /// 3. 切回 `legacy` ⇒ 键**又消失**（保留回退开关，不是单向开关）。
    ///
    /// 变异（任一都会让本用例红）：让 `legacy` 也跑影子、让 `shadow` 不跑影子，
    /// 或把模式读成常量（切档不生效）。
    #[test]
    fn recognize_mode_switch_toggles_album_shadow_and_rolls_back() {
        let conn = album_shadow_fixture_db(recognize_mode::LEGACY);
        let ids = vec![1i64, 2, 3, 4];
        let propose = |conn: &rusqlite::Connection, id: i64, min: f64| {
            propose_one_core(conn, id, min, false).map_err(|e| e.to_string())
        };
        // 同一份源曲目表：第 1 首被排到最后 ⇒ 轨号整体错位 3 首。
        let fetch = |_c: &rusqlite::Connection, ok: &[i64]| {
            ok.iter()
                .map(|_| discogs_with_titles(&["曲2", "曲3", "曲1"]))
                .collect::<Vec<_>>()
        };

        let legacy = batch_propose_with(&conn, &ids, 0.85, fetch, propose);
        assert!(
            legacy.iter().all(|v| v.get("album_shadow").is_none()),
            "legacy 档不得产出影子报告（新规则默认不上线）：{legacy:?}"
        );

        config::save(&conn, "recognize.mode", Some(recognize_mode::SHADOW)).unwrap();
        let shadow = batch_propose_with(&conn, &ids, 0.85, fetch, propose);
        let with_shadow: Vec<&serde_json::Value> = shadow
            .iter()
            .filter(|v| v.get("album_shadow").is_some())
            .collect();
        assert_eq!(
            with_shadow.len(),
            3,
            "shadow 档同专辑 3 首都要带上本组报告：{shadow:?}"
        );
        let report = &with_shadow[0]["album_shadow"];
        assert_eq!(report["moved"], 3, "整体错位时三首都变：{report}");
        assert_eq!(report["changed"], 3, "改变条数要按夹具口径：{report}");
        assert_eq!(report["unmatched"], 0);

        config::save(&conn, "recognize.mode", Some(recognize_mode::LEGACY)).unwrap();
        let back = batch_propose_with(&conn, &ids, 0.85, fetch, propose);
        assert!(
            back.iter().all(|v| v.get("album_shadow").is_none()),
            "切回 legacy 后影子必须消失（可回退）：{back:?}"
        );
    }
    /// 影子注解**只加键**：既有字段（提案 / 采纳结论 / 分数 / 理由）逐项不变。
    ///
    /// 这是「影子不改提案」的行为断言：直接喂一份既有 payload，注解后逐字段比对，
    /// 不看实现是不是恰好写在 `to_payload()` 之后。
    #[test]
    fn annotate_album_shadow_only_adds_key() {
        let mut items = vec![
            serde_json::json!({
                "track_id": 1, "ok": false, "score": 0.42, "reason": "低分转人工",
                "proposals": [{"field": "title", "from": "曲1", "to": "晴天"}],
            }),
            serde_json::json!({
                "track_id": 2, "ok": true, "score": 0.91, "reason": null,
                "proposals": [],
            }),
        ];
        let before = items.clone();
        let entries: Vec<album_shadow::Entry> = [1i64, 2]
            .iter()
            .map(|id| album_shadow::Entry {
                track_id: *id,
                album: "叶惠美".into(),
                album_artist: "周杰伦".into(),
                local: album_shadow::LocalTrack {
                    track_id: *id,
                    meta: TrackMeta {
                        title: Some(format!("曲{id}")),
                        artist: Some("周杰伦".into()),
                        album: Some("叶惠美".into()),
                        duration_sec: 200,
                        track_no: Some(u32::try_from(*id).unwrap_or(1)),
                        year: Some(2003),
                        source_trust: 1.0,
                        album_artist: None,
                        disc_no: None,
                    },
                },
                // 源顺序反过来 ⇒ 两首都算「会变」。
                source_tracks: vec![
                    album_shadow::SourceTrack {
                        title: "曲2".to_string(),
                        artist: None,
                        album: None,
                        track_no: Some(2),
                        disc_no: None,
                    },
                    album_shadow::SourceTrack {
                        title: "曲1".to_string(),
                        artist: None,
                        album: None,
                        track_no: Some(1),
                        disc_no: None,
                    },
                ],
            })
            .collect();

        annotate_album_shadow(&mut items, entries);

        for (before, after) in before.iter().zip(items.iter()) {
            for key in ["track_id", "ok", "score", "reason", "proposals"] {
                assert_eq!(before[key], after[key], "影子注解不得改既有字段 {key}");
            }
            assert!(
                after["album_shadow"].is_object(),
                "结构化组必须补上 album_shadow 键"
            );
        }
        assert_eq!(items[0]["album_shadow"]["moved"], 2);
        assert_eq!(items[0]["album_shadow"]["changed"], 2);
    }

    /// #794 / #15 AC4：影子开着不改变正常刮削的任何结论，也不挡它把整批跑完。
    ///
    /// 走**生产并行路径** `batch_propose_parallel_with`（`/api/scrape/batch` 用的就是它，
    /// 见 `batch_propose_parallel`），而不是只给测试用的串行 `batch_propose_with` ——
    /// 否则只在并行外壳里新增的阻塞 / 丢项变异抓不到（#794 验证会话的 CE1/CE2）。
    ///
    /// 同一批带专辑结构的曲目 + 同一份源曲目表，分别跑 `legacy` 与 `shadow`：
    /// - **不阻塞**：整批 5 秒内返回（影子若被改成阻塞等待，这里会超时变红）；
    /// - **完成断言**（不是"没报错"）：两档都把整批 4 首都产出逐曲 payload；
    /// - **逐项相等**：剥掉影子专属的 `album_shadow` 键后逐字段完全一致；
    /// - 影子确实跑了（否则相等断言是空转）。
    ///
    /// 变异：让 `shadow` 档的对齐结论泄漏进提案、让影子注解改写既有字段、
    /// 让 `shadow` 档提前返回丢掉 item、或在影子路径里阻塞等待 —— 本用例都红。
    #[test]
    fn shadow_mode_scrape_conclusions_equal_legacy_and_batch_completes() {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("mt-794-shadow-{}-{seq}", std::process::id()));
        let _dir_guard = DirGuard::install(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let ids = vec![1i64, 2, 3, 4];
        // 生产并行路径每路各开一条连接：夹具必须落文件库，`open_conn` 才拿得到同一份数据。
        // 返回 (items, 墙钟耗时)：用来钉「影子不能把整批拖慢」。
        let run = |mode: &str| -> (Vec<serde_json::Value>, std::time::Duration) {
            let db_path = dir.join(format!("{mode}.db"));
            seed_album_shadow_fixture(&mt_db::open_migrated(&db_path).unwrap(), mode);
            let (tx, rx) = std::sync::mpsc::channel();
            let ids2 = ids.clone();
            let db_path2 = db_path.clone();
            let started = std::time::Instant::now();
            std::thread::spawn(move || {
                let items = batch_propose_parallel_with(
                    &ids2,
                    0.85,
                    2, // 与生产同一受控并行外壳
                    || mt_db::open_migrated(&db_path2).map_err(|e| e.to_string()),
                    |_c, ok| {
                        ok.iter()
                            .map(|_| discogs_with_titles(&["曲2", "曲3", "曲1"]))
                            .collect()
                    },
                    |conn, id, min| {
                        propose_one_core(conn, id, min, false).map_err(|e| e.to_string())
                    },
                );
                let _ = tx.send(items);
            });
            let items = rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("影子档批量刮削 5 秒内没跑完（被阻塞 / 卡住）");
            (items, started.elapsed())
        };

        let (legacy, _) = run(recognize_mode::LEGACY);
        let (shadow, shadow_elapsed) = run(recognize_mode::SHADOW);

        // 不阻塞：影子只多算一份分歧，不能把整批从毫秒级拖成秒级。
        // 夹具 4 首的基础耗时是亚秒级；留 2 秒余量吸收机器抖动，
        // 但足以打红「在返回前 sleep / join 一个必然超时的任务」这类阻塞变异。
        assert!(
            shadow_elapsed < std::time::Duration::from_secs(2),
            "影子把整批拖到 {shadow_elapsed:?}（应亚秒级）：影子运行不得阻塞正常刮削"
        );

        // 完成断言：影子档必须把整批跑完，每首都落了真正的逐曲 payload。
        assert_eq!(
            shadow.len(),
            ids.len(),
            "影子开着也要把整批跑完，不能半途卡住 / 丢项：{shadow:?}"
        );
        for (i, item) in shadow.iter().enumerate() {
            assert!(
                item.get("proposals").is_some() && item.get("score").is_some(),
                "影子档第 {i} 首没有逐曲结论（卡住或留空位）：{item:?}"
            );
        }

        // 影子确实跑了：有专辑结构的组要带分歧明细，否则下面的相等断言是空转。
        assert!(
            shadow.iter().any(|v| v.get("album_shadow").is_some()),
            "shadow 档必须真的产出影子分歧，本用例才有意义：{shadow:?}"
        );

        // 剥掉影子专属键后，两档逐曲 payload 必须逐字段完全一致。
        let strip = |items: &[serde_json::Value]| -> Vec<serde_json::Value> {
            items
                .iter()
                .map(|v| {
                    let mut v = v.clone();
                    if let Some(obj) = v.as_object_mut() {
                        obj.remove("album_shadow");
                    }
                    v
                })
                .collect()
        };
        assert_eq!(
            strip(&shadow),
            strip(&legacy),
            "影子只多一份分歧明细，不得改变提案 / 采纳结论 / 分数 / 理由 / 计数"
        );
    }

    /// 源曲目表缺一首（缺轨）时，影子报告把那一首记成 unmatched，其余照常配对。
    #[test]
    fn batch_album_shadow_marks_missing_track_unmatched() {
        let conn = album_shadow_fixture_db("shadow");
        let ids = vec![1i64, 2, 3];
        let items = batch_propose_with(
            &conn,
            &ids,
            0.85,
            |_c, ok| {
                ok.iter()
                    .map(|_| discogs_with_titles(&["曲1", "曲2"]))
                    .collect()
            },
            |conn, id, min| propose_one_core(conn, id, min, false).map_err(|e| e.to_string()),
        );
        let report = &items[0]["album_shadow"];
        assert_eq!(report["tracks"], 3);
        assert_eq!(report["paired"], 2, "前两首照常配上：{report}");
        assert_eq!(report["unmatched"], 1, "「曲3」源里没有：{report}");
        assert_eq!(report["moved"], 0);
        assert_eq!(report["changed"], 1);
    }

    /// #810：`v2` 档下曲名取专辑级对齐的结论 —— 本地曲名是占位符（`Track01`）时，
    /// 逐曲路径「标题在源曲目表里唯一命中」一首也给不出，专辑级对齐仍能对上是哪一首。
    ///
    /// 变异（`align_conclusions` 的结果不交给 `album_proposals_from_sources`，
    /// 即退回逐曲口径）下每首都拿不到 title 建议：本用例红。
    #[test]
    fn batch_v2_concludes_title_from_album_alignment() {
        let conn = album_shadow_fixture_db("v2");
        // 占位符曲名：源曲目表里一首也命中不了，逐曲路径给不出曲序/曲名。
        conn.execute("UPDATE tag SET title = 'Track0' || track_no", [])
            .unwrap();
        let ids = vec![1i64, 2, 3];
        let items = batch_propose_with(
            &conn,
            &ids,
            0.85,
            |_c, ok| {
                ok.iter()
                    .map(|_| discogs_with_titles(&["曲1", "曲2", "曲3"]))
                    .collect()
            },
            |conn, id, min| propose_one_core(conn, id, min, false).map_err(|e| e.to_string()),
        );
        for (i, id) in ids.iter().enumerate() {
            let props = items[i]["proposals"]
                .as_array()
                .unwrap_or_else(|| panic!("第 {id} 首的 proposals 必须是数组：{:?}", items[i]));
            let title = props
                .iter()
                .find(|p| p["field"] == "title")
                .unwrap_or_else(|| panic!("第 {id} 首必须得到对齐后的曲名：{:?}", items[i]));
            assert_eq!(title["to"], format!("曲{id}"), "曲名必须按对齐位置给出");
            assert_eq!(title["source"], "discogs");
        }
    }

    /// 同一份夹具在 `legacy` 与 `shadow` 档**都不得**出现上面的对齐结论
    /// （新识别规则不上线；影子只数分歧、不改提案）。
    ///
    /// 变异（把 `v2` 的结论按「非 legacy 即开」接上，或无条件接上）下本用例红。
    #[test]
    fn batch_legacy_and_shadow_do_not_conclude_from_album_alignment() {
        let ids = vec![1i64, 2, 3];
        for mode in ["legacy", "shadow"] {
            let conn = album_shadow_fixture_db(mode);
            conn.execute("UPDATE tag SET title = 'Track0' || track_no", [])
                .unwrap();
            let items = batch_propose_with(
                &conn,
                &ids,
                0.85,
                |_c, ok| {
                    ok.iter()
                        .map(|_| discogs_with_titles(&["曲1", "曲2", "曲3"]))
                        .collect()
                },
                |conn, id, min| propose_one_core(conn, id, min, false).map_err(|e| e.to_string()),
            );
            for (i, id) in ids.iter().enumerate() {
                let props = items[i]["proposals"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                for field in ["title", "track_no"] {
                    assert!(
                        props.iter().all(|p| p["field"] != field),
                        "{mode} 档不得按对齐给出 {field} 结论（第 {id} 首）：{:?}",
                        items[i]
                    );
                }
            }
        }
    }

    /// #812：`v2` 档下 `artist` / `album` 建议取**对齐位置**的源字段。
    ///
    /// 逐曲候选（"逐曲歌手"）本来占着 `artist` 字段：`v2` 档的专辑级对齐结论
    /// **接管**它 —— 用户看到的是同一张专辑的发行艺术家（"周杰伦"），而不是
    /// 逐曲匹配挑出来的那一个。
    ///
    /// 变异（去掉 `takeover`，或把对齐结论排到多源合并之后）下 `artist` 仍是
    /// "逐曲歌手"、且没有 `album` 建议：本用例红。
    #[test]
    fn batch_v2_takes_over_artist_and_album_from_album_alignment() {
        let conn = album_shadow_fixture_db("v2");
        // 本地专辑名不可用（杂项目录）⇒ 源专辑名才值得采用；
        // 本地艺术家与源发行艺术家不同 ⇒ 逐曲候选与对齐结论会打架。
        conn.execute("UPDATE tag SET album = '未分类', artist = '本地歌手'", [])
            .unwrap();
        let ids = vec![1i64, 2, 3, 4];
        let items = batch_propose_with(
            &conn,
            &ids,
            0.85,
            |_c, ok| {
                ok.iter()
                    .map(|_| discogs_with_titles(&["曲1", "曲2", "曲3"]))
                    .collect()
            },
            per_track_artist_outcome,
        );
        for (i, id) in ids.iter().enumerate() {
            let props = items[i]["proposals"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            if *id == 4 {
                // 平铺库（无专辑结构）：任何档位都不得按对齐给出结论。
                assert!(
                    props.iter().all(|p| p["field"] != "album"),
                    "平铺库不得按对齐给出 album 建议：{:?}",
                    items[i]
                );
                assert_eq!(
                    props
                        .iter()
                        .find(|p| p["field"] == "artist")
                        .and_then(|p| p["to"].as_str()),
                    Some("逐曲歌手"),
                    "平铺库没有对齐结论，逐曲候选必须原样保留：{:?}",
                    items[i]
                );
                continue;
            }
            let artist = props
                .iter()
                .find(|p| p["field"] == "artist")
                .unwrap_or_else(|| panic!("第 {id} 首必须得到 artist 建议：{:?}", items[i]));
            assert_eq!(
                artist["to"], "周杰伦",
                "artist 必须取对齐位置的源字段（第 {id} 首）：{:?}",
                items[i]
            );
            let album = props
                .iter()
                .find(|p| p["field"] == "album")
                .unwrap_or_else(|| panic!("第 {id} 首必须得到 album 建议：{:?}", items[i]));
            assert_eq!(
                album["to"], "叶惠美",
                "album 必须取对齐位置的源字段（第 {id} 首）：{:?}",
                items[i]
            );
        }
    }

    /// #812：`legacy` 档下**不得**出现对齐口径的 `artist` / `album` 建议 ——
    /// 逐曲候选照旧占着 `artist`，专辑名也不按对齐结论给。
    ///
    /// 变异（把 `takeover` 对所有档位都打开）下 `artist` 变成 "周杰伦"、
    /// 多出 `album` 建议：本用例红。
    #[test]
    fn batch_legacy_does_not_take_over_artist_and_album_from_album_alignment() {
        let conn = album_shadow_fixture_db("legacy");
        conn.execute("UPDATE tag SET album = '未分类', artist = '本地歌手'", [])
            .unwrap();
        let ids = vec![1i64, 2, 3];
        let items = batch_propose_with(
            &conn,
            &ids,
            0.85,
            |_c, ok| {
                ok.iter()
                    .map(|_| discogs_with_titles(&["曲1", "曲2", "曲3"]))
                    .collect()
            },
            per_track_artist_outcome,
        );
        for (i, id) in ids.iter().enumerate() {
            let props = items[i]["proposals"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let artist = props
                .iter()
                .find(|p| p["field"] == "artist")
                .unwrap_or_else(|| panic!("第 {id} 首必须保留逐曲的 artist 建议：{:?}", items[i]));
            assert_eq!(
                artist["to"], "逐曲歌手",
                "legacy 档不得用对齐结论接管逐曲候选（第 {id} 首）：{:?}",
                items[i]
            );
            assert!(
                props.iter().all(|p| p["field"] != "album"),
                "legacy 档不得按对齐给出 album 建议（第 {id} 首）：{:?}",
                items[i]
            );
        }
    }

    /// 逐曲路径给出的**错**艺术家建议：用来钉住 #812 的「接管」语义
    /// （`v2` 档由对齐结论接管它，`legacy` 档保留它）。
    fn per_track_artist_outcome(
        _conn: &rusqlite::Connection,
        _id: i64,
        _min: f64,
    ) -> Result<ProposeOutcome, String> {
        let mut out = ok_outcome(0.9);
        out.proposals.push(musicbrainz::Proposal {
            script_only: false,
            field: "artist".to_string(),
            from: Some("本地歌手".to_string()),
            to: "逐曲歌手".to_string(),
            source: "qq".to_string(),
            alternatives: Vec::new(),
        });
        Ok(out)
    }

    /// #810（验证回合阻塞项）：`v2` 档下**没配上**的曲目不得产生曲序结论，也不得退回
    /// 旧的「标题唯一命中」口径 —— 否则它会与已配上的那首撞同一个序号（用户确认后
    /// 写盘就是重复序号）。
    ///
    /// 变异（`AlbumAlignment::On(None)` 退回 `track_no_proposal`）下第 3 首会拿到
    /// `3→1`：本用例红。
    #[test]
    fn batch_v2_does_not_guess_track_no_for_unmatched_tracks() {
        let conn = album_shadow_fixture_db("v2");
        // 第 1、3 首同名「曲1」，源曲目表只有两首 ⇒ 第 3 首对不上。
        conn.execute("UPDATE tag SET title = '曲1' WHERE track_no IN (1, 3)", [])
            .unwrap();
        conn.execute("UPDATE tag SET title = '曲2' WHERE track_no = 2", [])
            .unwrap();
        let ids = vec![1i64, 2, 3];
        let items = batch_propose_with(
            &conn,
            &ids,
            0.85,
            |_c, ok| {
                ok.iter()
                    .map(|_| discogs_with_titles(&["曲1", "曲2"]))
                    .collect()
            },
            |conn, id, min| propose_one_core(conn, id, min, false).map_err(|e| e.to_string()),
        );
        let props = items[2]["proposals"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(
            props.iter().all(|p| p["field"] != "track_no"),
            "没配上的曲目不得猜曲序：{:?}",
            items[2]
        );
        assert!(
            props.iter().all(|p| p["field"] != "title"),
            "没配上的曲目不得猜曲名：{:?}",
            items[2]
        );
    }

    /// #810（第 2 轮验证 R4）：`v2` 档下**这组根本没比对过**（批次里只选中 1 首 /
    /// 平铺库）时必须退回旧的逐曲口径 —— v2 用户不该比 legacy 少拿建议。
    ///
    /// 变异（把「没参与对齐」也当「对齐了但没配上」处理、什么都不产生）下本用例红。
    #[test]
    fn batch_v2_falls_back_to_legacy_for_single_track_selection() {
        let conn = album_shadow_fixture_db("v2");
        // 只选 1 首 ⇒ 组不满足「≥2 首 + 有轨号」的专辑结构，对齐无从谈起。
        let ids = vec![1i64];
        let items = batch_propose_with(
            &conn,
            &ids,
            0.85,
            |_c, ok| {
                ok.iter()
                    .map(|_| discogs_with_titles(&["曲2", "曲3", "曲1"]))
                    .collect()
            },
            |conn, id, min| propose_one_core(conn, id, min, false).map_err(|e| e.to_string()),
        );
        let props = items[0]["proposals"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let track_no = props
            .iter()
            .find(|p| p["field"] == "track_no")
            .unwrap_or_else(|| panic!("单首批次仍须按旧口径给曲序：{:?}", items[0]));
        assert_eq!(track_no["to"], "3", "「曲1」在源里排第 3：{track_no}");
    }

    /// 本地曲名带后缀（`曲1 (Live)`）时，逐曲路径「唯一命中」对不上，专辑级对齐
    /// 仍能按轨号/专辑配对，并给出规范曲名。
    ///
    /// 变异（`conclusions` 不送到 `album_proposals_from_sources`）下本用例红。
    #[test]
    fn batch_v2_recovers_title_variant_from_alignment() {
        let conn = album_shadow_fixture_db("v2");
        conn.execute("UPDATE tag SET title = '曲' || track_no || ' (Live)'", [])
            .unwrap();
        let ids = vec![1i64, 2, 3];
        let items = batch_propose_with(
            &conn,
            &ids,
            0.85,
            |_c, ok| {
                ok.iter()
                    .map(|_| discogs_with_titles(&["曲1", "曲2", "曲3"]))
                    .collect()
            },
            |conn, id, min| propose_one_core(conn, id, min, false).map_err(|e| e.to_string()),
        );
        let props = items[0]["proposals"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let title = props
            .iter()
            .find(|p| p["field"] == "title")
            .unwrap_or_else(|| panic!("第 1 首必须得到规范曲名：{:?}", items[0]));
        assert_eq!(title["to"], "曲1", "后缀不该留在 v2 结论里：{title}");
    }

    /// #810：对齐结论 → 建议的翻译规则：**变了才给**（不产生噪音）。
    ///
    /// 变异（track_no 分支恒不产出，或相同值也产出）下本用例红。
    #[test]
    fn alignment_proposals_only_when_values_differ() {
        let shifted = album_shadow::Alignment {
            source_track_no: 3,
            source_disc_no: None,
            source_title: "曲1".into(),
            source_artist: None,
            source_album: None,
        };
        let props = alignment_proposals(&shifted, Some("Track01"), Some(1), None, None, None);
        let title = props
            .iter()
            .find(|p| p.field == "title")
            .unwrap_or_else(|| panic!("曲名变了必须给建议：{props:?}"));
        assert_eq!(title.to, "曲1");
        assert_eq!(
            title.from.as_deref(),
            Some("Track01"),
            "提案必须带上改前的值，复核界面才显示得出来"
        );
        let track_no = props
            .iter()
            .find(|p| p.field == "track_no")
            .unwrap_or_else(|| panic!("曲序变了必须给建议：{props:?}"));
        assert_eq!(track_no.to, "3");
        assert_eq!(
            track_no.from.as_deref(),
            Some("1"),
            "曲序提案同样要带改前的值"
        );

        let same = album_shadow::Alignment {
            source_track_no: 1,
            source_disc_no: None,
            source_title: "曲1".into(),
            source_artist: None,
            source_album: None,
        };
        assert!(
            alignment_proposals(&same, Some("曲1"), Some(1), None, None, None).is_empty(),
            "值与本地相同时不产生建议"
        );
    }

    /// 多碟：对齐结论里的源碟号也要翻译成 `disc_no` 建议（变了才给）。
    #[test]
    fn alignment_proposals_emit_disc_no_only_when_it_differs() {
        let aligned = album_shadow::Alignment {
            source_track_no: 1,
            source_disc_no: Some(2),
            source_title: "曲1".into(),
            source_artist: None,
            source_album: None,
        };
        let props = alignment_proposals(&aligned, Some("曲1"), Some(1), Some(1), None, None);
        let disc = props
            .iter()
            .find(|p| p.field == "disc_no")
            .unwrap_or_else(|| panic!("碟号变了必须给建议：{props:?}"));
        assert_eq!(disc.to, "2");
        assert_eq!(disc.from.as_deref(), Some("1"));
        assert!(
            alignment_proposals(&aligned, Some("曲1"), Some(1), Some(2), None, None)
                .iter()
                .all(|p| p.field != "disc_no"),
            "碟号相同时不产生建议"
        );
    }

    /// #812：艺术家 / 专辑名的翻译规则 —— **变了才给**（与曲名同一口径）。
    ///
    /// 变异（艺术家分支恒不产出，或相同值也产出）下本用例红。
    #[test]
    fn alignment_proposals_give_artist_and_album_only_when_values_differ() {
        let aligned = album_shadow::Alignment {
            source_track_no: 1,
            source_disc_no: None,
            source_title: "曲1".into(),
            source_artist: Some("周杰伦".into()),
            source_album: Some("叶惠美".into()),
        };
        let props = alignment_proposals(
            &aligned,
            Some("曲1"),
            Some(1),
            None,
            Some("本地歌手"),
            Some("未分类"),
        );
        let artist = props
            .iter()
            .find(|p| p.field == "artist")
            .unwrap_or_else(|| panic!("艺术家变了必须给建议：{props:?}"));
        assert_eq!(artist.to, "周杰伦");
        assert_eq!(artist.from.as_deref(), Some("本地歌手"));
        let album = props
            .iter()
            .find(|p| p.field == "album")
            .unwrap_or_else(|| panic!("专辑名变了必须给建议：{props:?}"));
        assert_eq!(album.to, "叶惠美");
        assert_eq!(album.from.as_deref(), Some("未分类"));

        // 值与本地相同 ⇒ 不产生建议（与曲名同一口径）。
        let same = alignment_proposals(
            &aligned,
            Some("曲1"),
            Some(1),
            None,
            Some("周杰伦"),
            Some("叶惠美"),
        );
        assert!(same.is_empty(), "值与本地相同时不产生建议：{same:?}");
    }

    /// #812：本地专辑名可用时**不**按对齐结论改专辑名 ——
    /// 现场/合辑/自建整理目录的目录名就是权威（`album_needs_source` 这条规矩）。
    ///
    /// 变异（去掉 `album_needs_source` 这道闸）下本用例红。
    #[test]
    fn alignment_proposals_keep_local_album_when_it_is_usable() {
        let aligned = album_shadow::Alignment {
            source_track_no: 1,
            source_disc_no: None,
            source_title: "曲1".into(),
            source_artist: None,
            source_album: Some("十二新作".into()),
        };
        let props = alignment_proposals(
            &aligned,
            Some("曲1"),
            Some(1),
            None,
            None,
            Some("魔天伦演唱会"),
        );
        assert!(
            props.iter().all(|p| p.field != "album"),
            "本地专辑名可用时不得按对齐改专辑名：{props:?}"
        );
    }

    /// #812：不给「信息变少」的建议 —— `周杰伦 袁咏琳` → `周杰伦` 会抹掉合作者。
    ///
    /// 变异（去掉 `loses_artist_info` 这道闸）下本用例红。
    #[test]
    fn alignment_proposals_do_not_lose_artist_info() {
        let aligned = album_shadow::Alignment {
            source_track_no: 1,
            source_disc_no: None,
            source_title: "曲1".into(),
            source_artist: Some("周杰伦".into()),
            source_album: None,
        };
        let props = alignment_proposals(
            &aligned,
            Some("曲1"),
            Some(1),
            None,
            Some("周杰伦 袁咏琳"),
            None,
        );
        assert!(
            props.iter().all(|p| p.field != "artist"),
            "信息变少不得作为建议：{props:?}"
        );
    }

    /// `legacy`（默认档）**不跑**专辑级对齐：新识别规则不上线（#15 AC1 / #1 §13）。
    ///
    /// 影子只在 `shadow` 档跑；默认档下批量响应里不得出现 `album_shadow` 键。
    /// 结论（逐曲独立识别）在两档下完全一样——这里只断言影子缺席。
    #[test]
    fn batch_skips_album_shadow_in_legacy_mode() {
        let conn = album_shadow_fixture_db("legacy");
        let ids = vec![1i64, 2, 3, 4];
        let items = batch_propose_with(
            &conn,
            &ids,
            0.85,
            |_c, ok| {
                ok.iter()
                    .map(|_| discogs_with_titles(&["曲2", "曲3", "曲1"]))
                    .collect()
            },
            |conn, id, min| propose_one_core(conn, id, min, false).map_err(|e| e.to_string()),
        );
        assert!(
            items.iter().all(|v| v.get("album_shadow").is_none()),
            "legacy 档不得产出影子报告（新识别规则不上线）：{items:?}"
        );
    }

    /// #802 / #15 AC2：`shadow` 档的批量**响应体**带跨组汇总（组数 / 总改变条数 /
    /// 总未匹配），且同组多首只算一次；`legacy` 档响应体形状**完全不变**。
    ///
    /// 变异（把 `summarize_payloads` 的去重删掉、改成逐首相加）下 `changed=9`：本用例红。
    #[test]
    fn batch_response_body_only_adds_shadow_summary_in_shadow_mode() {
        let ids = vec![1i64, 2, 3, 4];
        let run = |mode: &str| {
            let conn = album_shadow_fixture_db(mode);
            let items = batch_propose_with(
                &conn,
                &ids,
                0.85,
                |_c, ok| {
                    ok.iter()
                        .map(|_| discogs_with_titles(&["曲2", "曲3", "曲1"]))
                        .collect()
                },
                |conn, id, min| propose_one_core(conn, id, min, false).map_err(|e| e.to_string()),
            );
            batch_response_body(items, 10)
        };

        let shadow = run("shadow");
        let summary = &shadow["album_shadow"];
        assert_eq!(summary["groups"], 1, "同一张专辑 3 首只算一组：{shadow}");
        assert_eq!(summary["tracks"], 3);
        assert_eq!(
            summary["changed"], 3,
            "同组的 changed 不得被乘 3：{summary}"
        );
        assert_eq!(summary["unmatched"], 0);
        assert_eq!(shadow["limit"], 10, "既有字段必须原样保留：{shadow}");
        assert_eq!(
            shadow["items"].as_array().map(Vec::len),
            Some(4),
            "items 必须原样保留：{shadow}"
        );

        let legacy = run("legacy");
        assert!(
            legacy.get("album_shadow").is_none(),
            "legacy 档不得出现汇总键（响应体形状不变）：{legacy}"
        );
        assert_eq!(legacy["items"].as_array().map(Vec::len), Some(4));
    }

    /// 未设置过 `recognize.mode` 的库也按 `legacy` 走（默认档是代码默认值）。
    #[test]
    fn recognize_mode_defaults_to_legacy_without_any_stored_value() {
        let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
        assert_eq!(config::recognize_mode(&conn), "legacy");
    }

    /// 存了非法值也回落 `legacy`（读侧兜底，写侧另有 400 校验）。
    #[test]
    fn recognize_mode_falls_back_to_legacy_on_invalid_stored_value() {
        let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
        config::save(&conn, "recognize.mode", Some("v3")).unwrap();
        assert_eq!(config::recognize_mode(&conn), "legacy");
    }
}
