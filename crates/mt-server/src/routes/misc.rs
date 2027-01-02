//! 杂项 HTTP handlers：metrics、healthz、login、me、scope、pipeline、match、encoding、export、通知。
//!
//! 从 lib.rs 原样搬迁（T98）：函数体逐字未动。

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::AppState;
use crate::Auth;
use crate::api_err;
use crate::routes::review::ExportReq;
#[allow(unused_imports)]
use crate::{
    acoustid, albumsource, automation, config, coversource, discogssource, duplicates,
    encoding_scan, fingerprint, io, jobs, libraries, library_rules, locks, matcher, musicbrainz,
    notify, organize, patches, policy, qqsource, review, scanim, sources, textsource, trash, watch,
};
use crate::{beats_age, shutting_down};

pub(crate) async fn api_metrics(State(st): State<AppState>) -> Response {
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用");
    };
    let counts = |sql: &str| -> Vec<(String, i64)> {
        let mut out = Vec::new();
        // 指标查询失败不该影响整个 /api/metrics（例如迁移中途缺表）
        if let Ok(mut stmt) = conn.prepare(sql)
            && let Ok(rows) =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        {
            for row in rows.flatten() {
                out.push(row);
            }
        }
        out
    };
    let proposals = counts("SELECT status, count(*) FROM scrape_proposal GROUP BY status");
    let fp_kinds = counts("SELECT kind, count(*) FROM fingerprint GROUP BY kind");
    // 提案按来源分布：用来回答「中文源到底补了多少」，
    // 关注 AcoustID 失败集里的占比，而不是总量。
    let proposal_sources = counts(
        "SELECT coalesce(json_extract(payload, '$.proposals[0].source'), 'unknown'), count(*)
         FROM scrape_proposal GROUP BY 1",
    );
    let field_sources = counts("SELECT source, count(*) FROM tag_field_source GROUP BY source");
    let quota_used = acoustid::quota_used(&conn);
    let body = serde_json::json!({
        "proposals_by_status": proposals.into_iter().collect::<std::collections::HashMap<_, _>>(),
        "fingerprint_by_kind": fp_kinds.into_iter().collect::<std::collections::HashMap<_, _>>(),
        "proposal_sources": proposal_sources.into_iter().collect::<std::collections::HashMap<_, _>>(),
        "field_sources": field_sources.into_iter().collect::<std::collections::HashMap<_, _>>(),
        "acoustid": { "used_today": quota_used, "daily_limit": acoustid::daily_limit() },
        "musicbrainz_busy_secs": musicbrainz::busy_remaining(),
        "workers_age_secs": beats_age(),
        "shutting_down": shutting_down(),
    });
    Json(body).into_response()
}

#[derive(Debug, Serialize)]
pub(crate) struct HealthDto {
    ok: bool,
    version: &'static str,
    read_only: bool,
}

/// 后台 worker 停滞判定：healthz deep 与停滞通知后台任务共用，避免两边口径漂移。
pub(crate) fn stalled_workers(
    workers: &serde_json::Value,
    stale_secs: u64,
    wd: &crate::watchdog::WatchdogStats,
) -> Vec<String> {
    let mut stalled: Vec<String> = ["fp", "tags", "scrape"]
        .iter()
        .filter(|n| {
            workers
                .get(**n)
                .and_then(|v| v.as_u64())
                .map(|age| age > stale_secs)
                .unwrap_or(false)
        })
        .map(|n| n.to_string())
        .collect();
    // 看门狗只有「真挂住」才进停滞名单（#1024 残留）：超过 stale_secs 没有任何
    // 受保护调用成功返回，且槽位饱和或超时仍在发生。只是槽位饱和但最近还有
    // 成功返回 = 仍在推进，属于 degraded，由 deep health 的说明字段交代，
    // 不进这里（也就不再误报 503 / 「可能停滞」通知）。
    if wd.stalled(stale_secs) {
        stalled.push("watchdog".to_string());
    }
    stalled
}

/// 按当前配置/心跳计算此刻的停滞 worker 名单（停滞通知后台任务用）。
pub(crate) fn stalled_now() -> Vec<String> {
    let workers = beats_age();
    let stale_secs: u64 = config::cached_i64("health.stale_secs")
        .filter(|v| *v > 0)
        .unwrap_or(300) as u64;
    stalled_workers(&workers, stale_secs, &crate::watchdog::stats())
}

/// `/healthz?deep=1` 的输入快照：`health_deep_payload` 是纯函数，行为测试直接构造。
pub(crate) struct HealthDeepCtx {
    pub version: &'static str,
    pub read_only: bool,
    pub db_ok: bool,
    pub db_ms: u64,
    /// 各后台 worker 心跳年龄（`beats_age()`；null = 未启动）。
    pub workers_age: serde_json::Value,
    /// 停滞阈值（秒），与停滞通知共用。
    pub stale_secs: u64,
    pub wd: crate::watchdog::WatchdogStats,
    pub shutting_down: bool,
    pub journal_recovered: u32,
    pub journal_suspicious: u32,
}

/// watchdog 说明字段：把 active=64 这种内部数字翻译成运维能直接行动的一句话。
fn watchdog_note(
    wd: &crate::watchdog::WatchdogStats,
    stale_secs: u64,
    wd_stalled: bool,
) -> Option<String> {
    let cap = crate::watchdog::MAX_ACTIVE;
    if wd_stalled {
        if wd.saturated() {
            Some(format!(
                "看门狗停滞：槽位持续饱和（active={}/{}），最近 {stale_secs} 秒内没有任何受保护调用成功返回",
                wd.active, cap
            ))
        } else {
            Some(format!(
                "看门狗停滞：最近 {stale_secs} 秒内没有受保护调用成功返回，且超时仍在发生（持续超时、零成功）"
            ))
        }
    } else if wd.saturated() {
        // 走到这里 = 饱和但没判停滞：stalled() 为假说明最近 stale_secs 内有成功返回。
        Some(format!(
            "看门狗槽位饱和（active={}/{}），但 {} 秒前仍有受保护调用成功返回：读超时频繁，判降级不判停滞",
            wd.active,
            cap,
            wd.last_success_age_secs.unwrap_or(0)
        ))
    } else {
        None
    }
}

/// `/healthz?deep=1` 的判定与响应体（纯函数，行为测试见 misc_tests.rs）。
///
/// 503 与 ok 解耦（#1024 残留）：503 只留给真故障——db 探针失败/过慢，或停滞名单
/// 非空（worker 心跳超时、或看门狗真挂住）。看门狗槽位饱和但最近仍有受保护调用
/// 成功返回 = 「饱和但仍在推进」（NAS 读超时风暴，worker 实际还在干活）：
/// HTTP 200 + status=degraded + watchdog 说明，不再误报 503；
/// 真挂住（超过 stale_secs 零成功，且饱和或持续超时）仍然报 503 + stalled。
pub(crate) fn health_deep_payload(ctx: &HealthDeepCtx) -> (serde_json::Value, StatusCode) {
    let wd_stalled = ctx.wd.stalled(ctx.stale_secs);
    let stalled = stalled_workers(&ctx.workers_age, ctx.stale_secs, &ctx.wd);
    let stalled_empty = stalled.is_empty();
    // 饱和但仍在推进：不进停滞名单，但也不是「ok」——status=degraded 如实暴露。
    let saturated_progressing = ctx.wd.saturated() && !wd_stalled;
    let ok = ctx.db_ok && ctx.db_ms < 1000 && stalled_empty && !saturated_progressing;
    let body = serde_json::json!({
        "ok": ok,
        "status": if ok { "ok" } else { "degraded" },
        "version": ctx.version,
        "read_only": ctx.read_only,
        "db_ok": ctx.db_ok,
        "db_ms": ctx.db_ms,
        "workers_age_secs": ctx.workers_age,
        "stalled": stalled,
        // 看门狗线程：active 长时间不降 = 超时后仍挂在系统调用里的读在累积；
        // by_kind（#1024 残留）回答「超时到底来自哪类操作」。
        "watchdog": {
            "active": ctx.wd.active,
            "timed_out": ctx.wd.timed_out,
            "last_timeout_age_secs": ctx.wd.last_timeout_age_secs,
            "last_success_age_secs": ctx.wd.last_success_age_secs,
            "saturated": ctx.wd.saturated(),
            "stalled": wd_stalled,
            "note": watchdog_note(&ctx.wd, ctx.stale_secs, wd_stalled),
            "by_kind": ctx
                .wd
                .by_kind
                .iter()
                .map(|k| serde_json::json!({
                    "kind": k.kind,
                    "active": k.active,
                    "attempts": k.attempts,
                    "timeouts": k.timeouts,
                    "slot_timeouts": k.slot_timeouts,
                }))
                .collect::<Vec<_>>(),
        },
        "shutting_down": ctx.shutting_down,
        "journal_recovered": ctx.journal_recovered,
        "journal_suspicious": ctx.journal_suspicious,
    });
    let status = if !ctx.db_ok || ctx.db_ms >= 1000 || !stalled_empty {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::OK
    };
    (body, status)
}

pub(crate) async fn healthz(
    State(st): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let deep = q.get("deep").map(|v| v == "1").unwrap_or(false);
    if !deep {
        return Json(HealthDto {
            ok: true,
            version: env!("CARGO_PKG_VERSION"),
            read_only: st.read_only,
        })
        .into_response();
    }
    // 深度探测：真的碰一次数据库，并检查后台线程是否还在动。
    // 原来恒返回 ok:true——DB 被占、线程死光，探针依然是绿的。
    let t0 = std::time::Instant::now();
    let db_ok = st
        .read_conn()
        .and_then(|c| c.query_row("SELECT 1", [], |r| r.get::<_, i64>(0)).ok())
        .map(|v| v == 1)
        .unwrap_or(false);
    let db_ms = t0.elapsed().as_millis() as u64;
    // 默认超过 5 分钟没动视为停滞（阶段轮换周期 180 秒）；可在界面收紧，便于自测
    let stale_secs: u64 = config::cached_i64("health.stale_secs")
        .filter(|v| *v > 0)
        .unwrap_or(300) as u64;
    // 启动时的写盘 journal 收尾（#1003）：>0 说明上次是被硬杀的，值得看一眼
    let (journal_recovered, journal_suspicious) = super::infra::journal_recovery_stats();
    let ctx = HealthDeepCtx {
        version: env!("CARGO_PKG_VERSION"),
        read_only: st.read_only,
        db_ok,
        db_ms,
        workers_age: beats_age(),
        stale_secs,
        wd: crate::watchdog::stats(),
        shutting_down: shutting_down(),
        journal_recovered,
        journal_suspicious,
    };
    let (body, status) = health_deep_payload(&ctx);
    (status, Json(body)).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct LoginRequest {
    password: String,
}

/// 客户端 IP：中间件从 `ConnectInfo` 取出来塞进请求扩展，取不到就是 `None`。
///
/// 不用 `Option<ConnectInfo<..>>` 当提取器：axum 0.8 的 handler 约束不接受它
/// （`Option<T>` 要求 `T: OptionalFromRequestParts`，`ConnectInfo` 没实现），
/// 自己写 10 行反而稳定，也让「没有连接信息」这件事显式可见。
#[derive(Clone, Copy)]
pub(crate) struct PeerIp(pub Option<std::net::IpAddr>);

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for PeerIp {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &S,
    ) -> Result<Self, Self::Rejection> {
        Ok(PeerIp(parts.extensions.get::<std::net::IpAddr>().copied()))
    }
}

pub(crate) async fn login(
    State(st): State<AppState>,
    peer: PeerIp,
    Json(req): Json<LoginRequest>,
) -> Response {
    let ip = peer.0;
    // 连续失败后的退避：窗口内连正确密码也不放行（否则爆破照样能撞进来）
    if let Some(secs) = st.auth.login_retry_after(ip) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [(axum::http::header::RETRY_AFTER, secs.to_string())],
            Json(serde_json::json!({ "ok": false, "retry_after": secs })),
        )
            .into_response();
    }
    match st.auth.issue_session(&req.password) {
        Some(tok) => {
            st.auth.login_succeeded(ip);
            (
                StatusCode::OK,
                [(axum::http::header::SET_COOKIE, Auth::cookie_header(&tok))],
                Json(serde_json::json!({ "ok": true })),
            )
                .into_response()
        }
        None => {
            st.auth.login_failed(ip);
            api_err(StatusCode::UNAUTHORIZED, 1, "密码不正确")
        }
    }
}

pub(crate) async fn api_export(State(st): State<AppState>, Json(req): Json<ExportReq>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let body = match req.format.as_str() {
        // #901：CSV 只写用户勾选的列。缺省/空 ⇒ 全部列（与今天逐字节一致）；
        // 未知列 400（与「未知格式」同一口径），而不是静默忽略——那正是这次要修的毛病。
        "csv" => match io::resolve_csv_fields(req.fields.as_deref().unwrap_or(&[])) {
            Ok(fields) => io::export_csv(&conn, &fields).map_err(|e| e.to_string()),
            Err(bad) => return api_err(StatusCode::BAD_REQUEST, 2, format!("未知导出列 {bad}")),
        },
        "json" => io::export_json(&conn).map_err(|e| e.to_string()),
        "m3u8" => io::export_m3u(&conn).map_err(|e| e.to_string()),
        "mtlib" => io::export_mtlib(&conn).map_err(|e| e.to_string()),
        other => return api_err(StatusCode::BAD_REQUEST, 2, format!("未知格式 {other}")),
    };
    let ctype = match req.format.as_str() {
        "csv" => "text/csv; charset=utf-8",
        "json" | "mtlib" => "application/json",
        "m3u8" => "audio/x-mpegurl",
        _ => "application/octet-stream",
    };
    match body {
        Ok(text) => ([(axum::http::header::CONTENT_TYPE, ctype)], text).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e),
    }
}

pub(crate) async fn api_scope_get(State(st): State<AppState>) -> Response {
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用");
    };
    let prefix: String = conn
        .query_row(
            "SELECT value FROM preference WHERE key = 'scope.prefix'",
            [],
            |r| r.get(0),
        )
        .ok()
        .filter(|v: &String| !v.trim().is_empty())
        .unwrap_or_else(|| std::env::var("MT_SCOPE_PREFIX").unwrap_or_default());
    Json(serde_json::json!({ "prefix": prefix })).into_response()
}

pub(crate) async fn api_scope_set(
    State(st): State<AppState>,
    Json(req): Json<serde_json::Value>,
) -> Response {
    let prefix = req
        .get("prefix")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .trim()
        .to_string();
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match conn.execute(
        "INSERT INTO preference (key, value, updated_at) VALUES ('scope.prefix', ?1, unixepoch())
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = unixepoch()",
        params![prefix],
    ) {
        Ok(_) => Json(serde_json::json!({ "ok": true, "prefix": prefix })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 后台流水线当前在跑哪个阶段、还有多久切换、各阶段积压多少。
/// 三个任务互相抢资源，界面上必须说清楚"现在轮到哪里、为什么慢"。
pub(crate) async fn api_pipeline_state(State(st): State<AppState>) -> Response {
    let slot: u64 = config::cached_i64("stage.slot_secs")
        .filter(|n| *n > 0)
        .unwrap_or(180) as u64;
    let manual_stage = config::cached("stage")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let manual = !manual_stage.is_empty() && manual_stage != "all" && manual_stage != "auto";
    let stage = if manual {
        manual_stage
    } else {
        // 自动轮换：具体阶段由 worker 内部计时决定，这里如实报告“轮换中”
        "auto".to_string()
    };

    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用");
    };
    let one = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap_or(0) };
    let fp = one("SELECT count(*) FROM track
         WHERE fp_status IS NULL OR fp_status = 'pending' OR fp_status = 'claimed'");
    let tags = one(
        "SELECT count(*) FROM track t LEFT JOIN tag g ON g.track_id = t.id
         WHERE (g.track_id IS NULL OR coalesce(g.extras_json,'') LIKE '%InferredFrom%')
           AND coalesce(g.extras_json,'') NOT LIKE '%UnreadableFormat%'",
    );

    Json(serde_json::json!({
        "stage": stage,
        "manual": manual,
        "slot_secs": slot,
        "backlog": { "fp": fp, "tags": tags },
    }))
    .into_response()
}

/// 把写入失败的建议放回待确认队列，重新走一遍确认/写入。
pub(crate) async fn api_scrape_retry_failed(State(st): State<AppState>) -> Response {
    // 只把建议行从 failed 翻回 pending，不碰音频文件 → 只读挂载下放行
    // （ADR-0003 / #574 A）。
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match conn.execute(
        "UPDATE scrape_proposal SET status = 'pending', updated_at = unixepoch()
         WHERE status = 'failed'",
        [],
    ) {
        Ok(n) => Json(serde_json::json!({ "ok": true, "requeued": n })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

pub(crate) async fn api_list_notifications(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match notify::list(&conn, 100) {
        Ok(items) => Json(serde_json::json!({ "items": items })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

pub(crate) async fn api_read_notification(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match notify::mark_read(&conn, id) {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[allow(clippy::result_large_err)]
pub(crate) async fn api_me(State(st): State<AppState>) -> Response {
    Json(serde_json::json!({
        "ok": true,
        "read_only": st.read_only,
        "data_dir": st.data_dir.to_string_lossy(),
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct AutomationCfgReq {
    level: Option<i64>,
    #[serde(default)]
    auto_scan: Option<bool>,
    #[serde(default)]
    auto_scan_interval_min: Option<i64>,
}

pub(crate) async fn api_automation_cfg_get(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let get = |key: &str, def: i64| -> i64 {
        conn.query_row(
            "SELECT value FROM preference WHERE key=?1",
            params![key],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(def)
    };
    Json(serde_json::json!({
        "level": get("automation_level", 1),
        "auto_scan": get("auto_scan", 0) != 0,
        "auto_scan_interval_min": get("auto_scan_interval_min", 30),
        "auto_scan_last": get("auto_scan_last", 0),
    }))
    .into_response()
}

pub(crate) async fn api_automation_cfg_put(
    State(st): State<AppState>,
    Json(req): Json<AutomationCfgReq>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let set = |key: &str, value: String| -> rusqlite::Result<()> {
        conn.execute(
            "INSERT INTO preference (key, value, updated_at) VALUES (?1, ?2, unixepoch())
             ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
            params![key, value],
        )?;
        Ok(())
    };
    if let Some(level) = req.level
        && let Err(e) = set("automation_level", level.clamp(0, 3).to_string())
    {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string());
    }
    if let Some(on) = req.auto_scan
        && let Err(e) = set("auto_scan", if on { "1".into() } else { "0".into() })
    {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string());
    }
    if let Some(min) = req.auto_scan_interval_min {
        let min = min.clamp(5, 24 * 60);
        if let Err(e) = set("auto_scan_interval_min", min.to_string()) {
            return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string());
        }
    }
    Json(serde_json::json!({ "ok": true })).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct MatchReq {
    track_id: i64,
}

/// `/api/match` 的响应体（纯函数，便于契约测试）。
///
/// 每个候选除了逐项 breakdown，还带 `evidence`：哪些**独立数据源**支持同一字段、
/// 哪些给了冲突值。缺字段时它是空数组，前端据此显示「无信号」而不是编造一致性。
///
/// U3：额外给每个候选一个 `score_breakdown`——逐维相似度、权重、实际贡献和证据。
/// 只暴露既有打分结果（`mt_core::score::ScoreBreakdown` + `Weights::default()`），
/// 不重新算分、不改算法；没有构成的候选（指纹置信度）显式为 null。
///
/// #1031 第 3b-2 片 + 迭代 8：每个候选带 `fusion`（多源投票置信度、分档、字段证据与
/// 信任校准决策），顶层带 `fusion`（全部融合字段、总体档位与 `calibrated_decision`）。
/// 本接口仍只展示：不改变 `pick` 与采纳判定（安全阈值 0.85 / `MIN_MARGIN` 保持原样）；
/// 校准后的 auto 条件约束的是后台刮削的自动采纳（见 `routes/scrape.rs`）。
// 生产 handler 已走 `match_payload_with_current`；本无现值封装保留给契约测试
// 与确实没有本地现值的调用方，避免库目标构建把它判成 dead_code。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn match_payload(cands: Vec<matcher::MatchCand>) -> serde_json::Value {
    match_payload_with_current(cands, &mt_sources::fuse::Current::default())
}

/// 带本地当前标签的 `/api/match` 响应体：融合时按 `current` 过滤掉与现值
/// 相同的字段（与 `fuse_candidates` 的提案语义一致）。
pub(crate) fn match_payload_with_current(
    mut cands: Vec<matcher::MatchCand>,
    current: &mt_sources::fuse::Current,
) -> serde_json::Value {
    let pick = matcher::pick(&cands);
    let evidence: Vec<_> = cands
        .iter()
        .map(|c| matcher::field_evidence(c, &cands))
        .collect();
    let fused = matcher::fuse_match_candidates(&cands, current);
    for cand in &mut cands {
        if cand.fusion.is_none() {
            cand.fusion = Some(matcher::candidate_fusion_for(cand, &fused));
        }
    }
    let fusion_fields = matcher::merge_candidate_fusion_fields(&cands);
    let overall_tier = matcher::overall_fusion_tier(&fusion_fields);
    let overall_decision = matcher::overall_calibrated_decision(&fusion_fields);
    let mut items = Vec::with_capacity(cands.len());
    for (cand, ev) in cands.into_iter().zip(evidence) {
        let breakdown = score_breakdown(&cand, &ev);
        let mut value = serde_json::to_value(cand).unwrap_or(serde_json::Value::Null);
        if let serde_json::Value::Object(map) = &mut value {
            map.insert(
                "evidence".to_string(),
                serde_json::to_value(ev).unwrap_or_default(),
            );
            map.insert(
                "score_breakdown".to_string(),
                serde_json::to_value(breakdown).unwrap_or_default(),
            );
        }
        items.push(value);
    }
    serde_json::json!({
        "candidates": items,
        "pick": { "best": pick.best, "ambiguous": pick.ambiguous, "margin": pick.margin },
        "fusion": {
            "tier": overall_tier.as_str(),
            "tier_label": overall_tier.label_zh(),
            "calibrated_decision": overall_decision,
            "fields": fusion_fields,
        },
    })
}

/// 把七维构成翻译成 API DTO；权重与贡献沿用引擎口径，不在服务侧另算一遍。
fn score_breakdown(
    cand: &matcher::MatchCand,
    evidence: &[matcher::FieldEvidence],
) -> Option<mt_api::CandidateScoreBreakdownDto> {
    let b = cand.breakdown.as_ref()?;
    let w = mt_core::score::Weights::default();
    let contributions: std::collections::HashMap<&str, f32> = b.weighted(&w).into_iter().collect();
    let fields: [(&str, &str, f32, f32, bool); 7] = [
        ("title", "标题", b.title, w.title, b.known[0]),
        ("artist", "艺术家", b.artist, w.artist, b.known[1]),
        ("album", "专辑", b.album, w.album, b.known[2]),
        ("duration", "时长", b.duration, w.duration, b.known[3]),
        ("track", "曲序", b.track, w.track, b.known[4]),
        ("trust", "源可信度", b.trust, w.trust, b.known[5]),
        ("year", "年份", b.year, w.year, b.known[6]),
    ];
    let dimensions = fields
        .into_iter()
        .map(
            |(field, label, score, weight, known)| mt_api::ScoreDimensionDto {
                field: field.into(),
                label: label.into(),
                score,
                weight,
                contribution: contributions.get(field).copied().unwrap_or(0.0),
                known,
                evidence: evidence
                    .iter()
                    .filter(|e| e.field == field)
                    .map(|e| mt_api::FieldEvidenceDto {
                        field: e.field.clone(),
                        agree: e.agree as u32,
                        conflict: e.conflict as u32,
                    })
                    .collect(),
            },
        )
        .collect();
    Some(mt_api::CandidateScoreBreakdownDto {
        total: cand.score as f32,
        dimensions,
    })
}

/// 搜索线程的结果：把「配置库开不了」和「搜索本身失败」分开。
///
/// 两者在 `api_match` 里的后果完全不同：前者是 fail-closed（按源关闭跳过，
/// 返回空候选），后者才该记 `mark_busy(120)` 触发 MB 熔断。
enum MbLegOutcome {
    Searched(Result<Vec<matcher::MatchCand>, String>),
    /// 独立连接打不开配置库：无从核对用户在 `/api/sources` 里的源开关。
    ConfigDbUnavailable,
}

/// 搜索腿的硬预算：MB 不可达时它的重试能拖到 80 秒，不能让它把请求拖死。
/// 拆成常量是为了测试能注入更短的预算，不必真等 8 秒（R372-01）。
const MB_SEARCH_BUDGET: std::time::Duration = std::time::Duration::from_secs(8);

/// 测试专用的搜索腿预算覆盖（毫秒；0 = 不覆盖，用生产常量）。
///
/// R382-06：走真实 router 的接线用例没有注入点，只能吃生产常量 8 秒；Windows
/// bind mount + 并发负载下 worker 偶尔超过 8 秒才把结果送回，请求就命中
/// `recv_timeout` 超时分支变成 502（并 `mark_busy(120)`），门禁随机变红。
/// 这里给**测试构建**留一个覆盖点：生产构建里这个符号不存在，
/// `mb_search_budget()` 直接返回常量，行为零改动。单位用毫秒，
/// 与既有「注入 50ms 预算」的边界用例同一量级。
#[cfg(test)]
static MB_SEARCH_BUDGET_OVERRIDE_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// 取搜索腿预算：测试可覆盖，生产恒为 `MB_SEARCH_BUDGET`。
fn mb_search_budget() -> std::time::Duration {
    #[cfg(test)]
    {
        let ms = MB_SEARCH_BUDGET_OVERRIDE_MS.load(std::sync::atomic::Ordering::SeqCst);
        if ms > 0 {
            return std::time::Duration::from_millis(ms);
        }
    }
    MB_SEARCH_BUDGET
}

/// `/api/match` 的 MusicBrainz 发行搜索腿（含硬预算与熔断判定）。
///
/// 单独成函数是为了可测：`open`（独立连接工厂）、搜索器、熔断器、预算都可注入，
/// 才能在不触网、不碰进程级 `BUSY_UNTIL`、也不真等 8 秒的前提下钉住
/// 「开库失败 → 空候选、不置 busy、仍留诊断」这条 fail-closed 分支（issue #365）。
/// 生产调用点传入的全是真实实现，控制流（含超时与熔断判定）与拆分前一致；
/// 与旧代码唯一有意的差别是开库失败的 `warn!` 留在**失败发生点（worker 内）**——
/// 若挪到接收侧，开库慢过预算时调用方会先走超时分支，诊断就被丢掉了（R372-01）。
///
/// `mb_busy` 与 `budget` 由调用点传入：测试不必改全局熔断状态，也不必真等 8 秒。
///
/// `open` 刻意绑 `FnMut` 而**不是** `FnOnce`（issue #378 / H-372-1）：绑 `FnOnce`
/// 时失败分支在类型上根本拿不到第二条连接，「开库失败不得再搜索」只能写成一条
/// 由类型签名保证的恒真断言（PR #372 自述的「开库失败仍搜索」这条变异证据
/// 当时是假的）。放开成 `FnMut` 后，「失败分支回退到另一条连接再搜索」与
/// 「失败后重试开库」这两种**可编译的真实改坏形态**才成立，对应用例才有鉴别力。
/// 生产实现仍然只调一次 `open`（`mt_db::open`），控制流没有变化。
fn mb_search_leg_with<O, S, B>(
    q: &mt_sources::ReleaseQuery,
    rel: &str,
    mb_busy: bool,
    budget: std::time::Duration,
    mut open: O,
    mut search: S,
    mut mark_busy: B,
) -> Result<Vec<matcher::MatchCand>, String>
where
    O: FnMut() -> Result<rusqlite::Connection, String> + Send + 'static,
    S: FnMut(
            &rusqlite::Connection,
            &mt_sources::ReleaseQuery,
        ) -> Result<Vec<matcher::MatchCand>, String>
        + Send
        + 'static,
    B: FnMut(u64),
{
    // MB 已知繁忙/不可达：直接走文本源，别让每个曲目都白等一次超时。
    if mb_busy {
        return Err("MusicBrainz 繁忙（跳过）".to_string());
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let (q2, rel2) = (q.clone(), rel.to_string());
    // 门闩在搜索入口：MB 关闭时 `search_gated_with` 在构造客户端之前就返回
    // 空候选（源关闭 = 跳过），这条线程不会产生任何 MB 请求（#102 AC1）。
    std::thread::spawn(move || {
        let out = match open() {
            Ok(c) => {
                MbLegOutcome::Searched(matcher::search_multi(&q2, &rel2, &mut |qq| search(&c, qq)))
            }
            Err(e) => {
                // 诊断必须打在**失败发生点**，不能等接收侧拿到结果再打：
                // `open` 卡在 `PRAGMA journal_mode`/`busy_timeout` 的锁上可能
                // 超过整个预算，调用方先走超时分支把消息丢掉（R372-01）。
                tracing::warn!(
                    target: "mt_server::match",
                    error = %e,
                    "配置库独立连接开库失败：MusicBrainz 按「源关闭」fail-closed（不是用户在设置里关闭）"
                );
                MbLegOutcome::ConfigDbUnavailable
            }
        };
        let _ = tx.send(out);
    });
    match rx.recv_timeout(budget) {
        Ok(MbLegOutcome::Searched(Ok(cands))) => Ok(cands),
        Ok(MbLegOutcome::Searched(Err(e))) => {
            // 连不上不算「没结果」：标一段时间繁忙，后续请求直接走文本源，
            // 免得每个曲目都白等一次超时
            if !e.contains("无结果") && !e.contains("no result") {
                mark_busy(120);
            }
            Err(e)
        }
        // 配置库独立连接打不开：**按「源关闭 → 跳过」处理（fail-closed）**，
        // 与 `matcher::text_source_on(None, ..)` 同一口径（issue #365 修法 3）：
        //
        // - 为什么 fail-closed：开关存在配置库里，库打不开就无从核对用户在
        //   `/api/sources` 里的选择。猜「开」会在用户已关闭 MB 时照样出网，
        //   违背 #102「关闭后零请求」；不猜就只能是「关」。
        // - 为什么不能返回 `Err`：`api_match` 把 `Err` 当成「MB 连不上」→
        //   `mark_busy(120)` 熔断两分钟，且请求变成 502；而这里只是本地配置库
        //   抖动（入口刚用同一个库判过「MB 已启用」，所以真实原因多半是连接
        //   池/磁盘/权限）。一次本地故障不该把远端源熔断，也不该盖掉既有的
        //   文本源/指纹降级路径——返回空候选让它们继续各自工作。
        // - 诊断（`warn!` + target `mt_server::match`）在 worker 的产生点就打，
        //   这里只负责按「源关闭」返回空候选，不再重复打第二条。
        Ok(MbLegOutcome::ConfigDbUnavailable) => Ok(Vec::new()),
        Err(_) => {
            mark_busy(120);
            Err(format!(
                "MusicBrainz 超时（{} 秒）",
                budget.as_secs().max(1)
            ))
        }
    }
}

pub(crate) async fn api_match(State(st): State<AppState>, Json(req): Json<MatchReq>) -> Response {
    let q = {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        // #102 AC1：源开关的判定统一走 `config::source_enabled`（唯一真值），
        // 不再在这里手抄一份 `sources` JSON 的读法——两处手抄一旦漂移，
        // 用户在 /api/sources 关掉 MB 也挡不住本路径出网。
        // 关闭后保持既有 409 语义：整个请求在出网之前结束（零 MB 请求）。
        if !config::mb_source_enabled(&conn) {
            return api_err(StatusCode::CONFLICT, 2, "MusicBrainz 源已在设置里禁用");
        }
        // 不存在的曲目按语义回 404：以前它一路走到 `query_for`，因为查不到标签
        // 被报成 400「曲目没有标签，无法匹配」——对「曲目不存在」给出了误导性原因。
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM track WHERE id = ?1)",
                rusqlite::params![req.track_id],
                |r| r.get(0),
            )
            .unwrap_or(false);
        if !exists {
            return api_err(StatusCode::NOT_FOUND, 2, "曲目不存在");
        }
        // 曲目路径：一次查询不行时，用它从文件名生成别的读法再查
        let rel = matcher::rel_path_of(&conn, req.track_id);
        let (title, artist) = matcher::tag_of(&conn, req.track_id);
        // 融合视图要按本地现值过滤「与现值相同」的字段（与 `fuse_candidates`
        // 的提案语义一致）：从库里读 title/artist/album/year 构造 `Current`。
        let current = matcher::current_from_meta(&matcher::local_meta(&conn, req.track_id));
        match matcher::query_for(&conn, req.track_id) {
            Ok(q) => (q, rel, title, artist, current),
            Err(e) => return api_err(StatusCode::BAD_REQUEST, 2, e),
        }
    };
    let (q, rel, title, artist, current) = q;
    let db_path = st.db_path.clone();
    let track_id = req.track_id;
    match tokio::task::spawn_blocking(move || {
        // 0) 指纹：按声音认歌，最准。独立连接（AcoustID 可能走网络几秒，
        //    不能占着全局那把锁）。
        let fp = mt_db::open(&db_path)
            .ok()
            .and_then(|c| matcher::fingerprint_cand(&c, track_id));
        if let Some(ref c) = fp
            && c.score >= 0.9
        {
            // 已经 0.9 以上，没必要再花 8 秒问文本源
            return Ok(vec![c.clone()]);
        }

        // MusicBrainz 已知繁忙/不可达时直接走文本源：否则光等它超时就要 35 秒以上，
        // 而网易云 150ms 就能给出结果。
        let mb_busy = crate::musicbrainz::busy_remaining().is_some();
        // 硬预算见 `MB_SEARCH_BUDGET`（8 秒，测试构建可覆盖）：MB 不可达时它的
        // 重试能拖到 80 秒，不能让它把请求拖死。超时后那个线程自己会结束（结果没人收），
        // 这里直接转文本源。
        // 独立连接全部由 `mb_search_leg_with` 自己开（AcoustID/MB 可能走网络几秒，
        // 不能占着全局那把锁）；开库失败的 fail-closed 语义与诊断都收在那一个函数里。
        let mb = mb_search_leg_with(
            &q,
            &rel,
            mb_busy,
            mb_search_budget(),
            {
                let mb_db = db_path.clone();
                move || mt_db::open(&mb_db).map_err(|e| e.to_string())
            },
            matcher::search,
            crate::musicbrainz::mark_busy,
        );
        let good = |c: &[matcher::MatchCand]| c.first().map(|x| x.score).unwrap_or(0.0) >= 0.6;
        let mut merged = match mb {
            Ok(c) if good(&c) => c,
            // MusicBrainz 连不上，或它没有像样候选 → 用免 key 的中文源兜底。
            // MB 整站 503 是常态，这条兜底决定「匹配」按钮还能不能用。
            other => {
                let mut cands = other.as_ref().ok().cloned().unwrap_or_default();
                // 用本地曲目的**完整标签**打分（时长/专辑/年份这时是真信号），
                // 不再只比标题和艺术家
                let conn = mt_db::open(&db_path).ok();
                let local = conn
                    .as_ref()
                    .map(|c| matcher::local_meta(c, track_id))
                    .unwrap_or_default();
                // #1031 第 3b-1 片（迭代 9 加本地侧车）：文本源 + 本地侧车候选统一走
                // SourceRegistry（多源派发 seam）；track_id 供宿主构造曲目路径上下文，
                // 本地文件源据此读同目录 album.nfo / .mt.json。
                // 开库失败时 fail-closed 返回空候选（与 #102「无法核对开关按关闭处理」同口径），
                // 不再回落绕过 registry 的旧 search_text_against 路径。
                let text = match (conn.as_ref(), title.as_deref()) {
                    (Some(c), Some(t)) => {
                        matcher::registry_text_candidates(c, track_id, &local, t, artist.as_deref())
                    }
                    _ => Vec::new(),
                };
                if text.is_empty() && fp.is_none() {
                    return other;
                }
                cands.extend(text);
                cands
            }
        };
        // 指纹候选放最前（分数也是最高的那档）
        if let Some(c) = fp {
            merged.push(c);
        }
        merged.sort_by(|a, b| b.score.total_cmp(&a.score));
        merged.truncate(20);
        Ok(merged)
    })
    .await
    {
        Ok(Ok(cands)) => Json(match_payload_with_current(cands, &current)).into_response(),
        Ok(Err(e)) => api_err(StatusCode::BAD_GATEWAY, 1, format!("源请求失败：{e}")),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct EncScanReq {
    pub(crate) limit: Option<i64>,
}

pub(crate) async fn api_encoding_scan(
    State(st): State<AppState>,
    Json(req): Json<EncScanReq>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match encoding_scan::scan(&conn, req.limit.unwrap_or(2000)) {
        Ok(res) => {
            let repair = res.rows.iter().filter(|r| r.status == "repair").count();
            let ambiguous = res.rows.iter().filter(|r| r.status == "ambiguous").count();
            Json(serde_json::json!({
                "rows": res.rows,
                "scanned": res.scanned,
                "repair": repair,
                "ambiguous": ambiguous,
            }))
            .into_response()
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[cfg(test)]
#[path = "misc_tests.rs"]
mod tests;
