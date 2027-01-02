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
pub(crate) fn narrow_payload_dropping_fields(original: &str, drop: &[&str]) -> Option<String> {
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
/// 迭代 8：在这层既有门控**之前**再加一道融合信任校准闸——payload 的
/// `fusion.calibrated_decision` 必须是 `"auto"`（缺失的旧 payload 或
/// review/none 一律 fail-closed 留待复核）。只收紧、不放宽任何既有条件。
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
    // 迭代 8：融合信任校准闸。旧 payload（无 fusion 键）按 none 处理，同样不自动写。
    let fusion_decision = payload_json
        .get("fusion")
        .and_then(|f| f.get("calibrated_decision"))
        .and_then(|v| v.as_str())
        .unwrap_or("none");
    if fusion_decision != "auto" {
        set_proposal_pending(conn, track_id);
        return AutoApplyOutcome::Kept;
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
/// 会统一简繁、全角、标点、空白与大小写；前端另写一份的话，「Willow Lane」和
/// 「Willow Lane!」会被误报成两个答案。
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

/// 复核队列里是否还有待补风险分的行（有才需要写锁做回填，#1036）。
fn review_risk_needs_backfill(conn: &rusqlite::Connection) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM scrape_proposal
            WHERE status = 'pending' AND risk IS NULL
              AND CASE WHEN json_valid(payload)
                       THEN coalesce(json_array_length(payload, '$.proposals'), 0)
                       ELSE 0 END > 0
         )",
        [],
        |r| r.get::<_, i64>(0).map(|n| n != 0),
    )
}

pub(crate) async fn api_scrape_proposals(
    State(st): State<AppState>,
    Query(q): Query<ProposalsQuery>,
) -> Response {
    // #1036：风险回填是写动作，只在确有待补行时才拿写锁；常态查询走只读连接，
    // 不再被扫描/写入/整理的全局写事务挡住。
    let needs_backfill = match st.read_conn() {
        Some(conn) => review_risk_needs_backfill(&conn).unwrap_or(true),
        None => true,
    };
    if needs_backfill {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        // #343 选项 C：风险落成列后，排序与分页都交给 SQL 对全表做；
        // 先把 score/payload 变更过的行按同一 Rust 公式补齐风险分。
        if let Err(e) = ensure_review_risk(&conn) {
            return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string());
        }
    }
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, "数据库打不开");
    };
    // 复核队列上限（自动化设置里可调）：超过就不再往界面上堆。
    // 走连接读本库的生效值，不读进程级缓存：缓存会被另一个库（并行测试/多库）的
    // reload 覆盖，队列上限于是跨库串值（迭代 13；同 config::recognize_mode 的坑）。
    let queue_max = config::value_i64(&conn, "review.queue_max")
        .filter(|n| *n > 0)
        .unwrap_or(200)
        .min(500);
    let limit = q.limit.unwrap_or(100).clamp(1, 500).min(queue_max);
    let offset = q.offset.unwrap_or(0).max(0);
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
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, "数据库打不开");
    };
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

/// 刮削进度的统一口径（`/api/scrape/state` 与 worker 写进 job 表的进度共用）。
///
/// 返回 `(total, processed, recent)`：
/// - `total` = 带 `chromaprint` 指纹的曲目数；
/// - `processed` = 这些曲目里已经写过 `scrape_proposal` 行的数量（与 `total`
///   同一个集合，因此不可能超过 `total`）；
/// - `recent` = 同一集合里近 10 分钟有更新的行数，用来算速率 / ETA。
///
/// 修复前 `processed` 数的是整张 `scrape_proposal`：没有 chromaprint 指纹、
/// 只走文本召回的项目也会写入该表，于是 `processed` 可能大于 `total`、
/// `pending` 被夹成 0，ETA 也被这些非指纹产出虚增。分子、分母、速率现在都
/// 只看同一批有 chromaprint 指纹的曲目。
pub(crate) fn scrape_progress(conn: &rusqlite::Connection) -> (i64, i64, i64) {
    let total: i64 = conn
        .query_row(
            "SELECT count(*) FROM fingerprint WHERE kind = 'chromaprint'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let processed: i64 = conn
        .query_row(
            "SELECT count(*) FROM scrape_proposal sp
             JOIN fingerprint f ON f.track_id = sp.track_id AND f.kind = 'chromaprint'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0)
        .min(total);
    // recent 是 processed 的子集；min 只作防御，避免将来查询口径漂移时速率虚高。
    let recent: i64 = conn
        .query_row(
            "SELECT count(*) FROM scrape_proposal sp
             JOIN fingerprint f ON f.track_id = sp.track_id AND f.kind = 'chromaprint'
             WHERE sp.updated_at > unixepoch() - 600",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0)
        .min(processed);
    (total, processed, recent)
}

/// 后台刮削状态：多少首还没跑过、多少首有建议待确认
pub(crate) async fn api_scrape_state(State(st): State<AppState>) -> Response {
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用");
    };
    let (total, done, recent) = scrape_progress(&conn);
    let with_props: i64 = conn
        .query_row(
            "SELECT count(*) FROM scrape_proposal WHERE status = 'pending' AND payload IS NOT NULL AND json_array_length(payload, '$.proposals') > 0",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    // 近 10 分钟实际产出速率 → 预计剩余时间（与 total/processed 同一口径）。
    // 受 MusicBrainz 1 请求/秒限制，7 万首是 20 小时级任务，用户需要知道这一点。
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
        // 这些值都走连接读本库的生效值，不读进程级缓存（迭代 13）。
        "threads": crate::config::scrape_threads_for(&conn),
        "enabled": config::value_bool(&conn, "scrape.enabled").unwrap_or(false),
        "min_score": scrape_min_score_from(config::value(&conn, "scrape.min_score")),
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
    scrape_min_score_from(config::cached("scrape.min_score"))
}

/// `scrape.min_score` 的解析与兜底：缓存版与连接版（`/api/scrape/state`）共用，
/// 两边不会对同一个脏值给出不同数字。
pub(crate) fn scrape_min_score_from(raw: Option<String>) -> f64 {
    raw.and_then(|v| v.trim().parse::<f64>().ok())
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
    /// #1031 第 3b-2 片：多源融合逐字段建议（置信度/分档/alternatives）。
    /// 迭代 8 起它的信任校准决策（`fusion.calibrated_decision == "auto"`）是
    /// 自动采纳的必要条件（`ok` 与 `auto_apply_pending_proposal` 均受其约束）；
    /// 它本身仍不进 `proposals` 写盘集合。
    pub fusion: Vec<mt_sources::FusedProposal>,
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
        let fusion_fields = matcher::fused_field_views(&self.fusion);
        let fusion_tier = matcher::overall_fusion_tier(&fusion_fields);
        let fusion_decision = matcher::overall_calibrated_decision(&fusion_fields);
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
            // #1031 第 3b-2 片 + 迭代 8：多源融合逐字段证据（置信度/分档/alternatives
            // + 信任校准证据与 `calibrated_decision`）。写盘口仍只认 proposals /
            // ConfirmedPatch 闸门；`calibrated_decision == "auto"` 是自动采纳必要条件。
            "fusion": {
                "tier": fusion_tier.as_str(),
                "tier_label": fusion_tier.label_zh(),
                "calibrated_decision": fusion_decision,
                "fields": fusion_fields,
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
/// 艺术家不给「信息变少」的建议（`陆云舟 许知夏` → `陆云舟`），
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
        // 「信息变少」不作为建议：`陆云舟 许知夏` → `陆云舟` 会抹掉合作者。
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
            source_trust: mt_sources::trust::source_trust("acoustid"),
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

/// #1031 第 3b-2 片：把多源召回的统一候选映射成 `SourceCandidate` 并跑
/// `fuse_candidates`，输出逐字段融合建议（置信度/分档/alternatives）。
///
/// 不改 `select_unified_hit` 的采纳判定，也不进写盘集合；迭代 8 起它的
/// 信任校准决策（`mt_sources::trust::conservative_fusion_decision`）作为
/// `ok` 与后台自动采纳的必要条件（见 `outcome_from_hits`、`auto_apply_pending_proposal`）。
fn fusion_from_hits(
    local: &TrackMeta,
    hits: &[textsource::UnifiedHit],
) -> Vec<mt_sources::FusedProposal> {
    let cands: Vec<mt_sources::provider::SourceCandidate> = hits
        .iter()
        .map(|h| mt_sources::provider::SourceCandidate {
            source_id: h.source.clone(),
            external_id: String::new(),
            title: h.meta.title.clone().filter(|t| !t.trim().is_empty()),
            artist: h.meta.artist.clone(),
            album: h.meta.album.clone(),
            year: h.meta.year,
            track_count: None,
            duration_sec: (h.meta.duration_sec > 0).then_some(h.meta.duration_sec),
            isrc: None,
            cover_urls: Vec::new(),
            score_hint: h.score,
            raw: serde_json::Value::Null,
        })
        .collect();
    matcher::fuse_source_candidates(&cands, &matcher::current_from_meta(local))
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
            fusion: Vec::new(),
        };
    };
    let fusion = fusion_from_hits(local, &hits);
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
            fusion,
        };
    }
    // ambiguous 时仍给建议，但 ok=false → 人工复核；信任度维度仍来自 recognizer。
    // 迭代 8：既有安全条件（accepted / 非歧义 / AcoustID 指纹命中 / 无
    // fingerprint_miss）全部保留，再叠加融合信任校准闸——只有 `auto`
    // （置信度 ≥ 0.80、≥2 源支持、胜出源信任 ≥ 0.85、无信任冲突）才允许自动采纳；
    // 单源、低质源多数、信任冲突、未知源/非有限 trust 一律降为 review（ok=false）。
    let fusion_auto = mt_sources::trust::conservative_fusion_decision(&fusion) == "auto";
    let ok = fusion_auto
        && sel.accepted
        && !sel.ambiguous
        && sel.hit.source == "acoustid"
        && !sel.hit.fingerprint_miss;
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
        fusion,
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
#[path = "scrape_tests.rs"]
mod tests;
