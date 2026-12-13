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
    let workers = beats_age();
    // 默认超过 5 分钟没动视为停滞（阶段轮换周期 180 秒）；可在界面收紧，便于自测
    let stale_secs: u64 = config::cached_i64("health.stale_secs")
        .filter(|v| *v > 0)
        .unwrap_or(300) as u64;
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
    let wd = crate::watchdog::stats();
    // 超时线程长期不降 = 大量读卡在系统调用里；超过 64 视为异常（正常并发远低于）。
    if wd.active > 64 {
        stalled.push("watchdog".to_string());
    }
    let ok = db_ok && db_ms < 1000 && stalled.is_empty();
    // 启动时的写盘 journal 收尾（#1003）：>0 说明上次是被硬杀的，值得看一眼
    let (journal_recovered, journal_suspicious) = super::infra::journal_recovery_stats();
    let body = serde_json::json!({
        "ok": ok,
        "status": if ok { "ok" } else { "degraded" },
        "version": env!("CARGO_PKG_VERSION"),
        "read_only": st.read_only,
        "db_ok": db_ok,
        "db_ms": db_ms,
        "workers_age_secs": workers,
        "stalled": stalled,
        // 看门狗线程：active 长时间不降 = 超时后仍挂在系统调用里的读在累积。
        "watchdog": {
            "active": wd.active,
            "timed_out": wd.timed_out,
            "last_timeout_age_secs": wd.last_timeout_age_secs,
        },
        "shutting_down": shutting_down(),
        "journal_recovered": journal_recovered,
        "journal_suspicious": journal_suspicious,
    });
    let status = if ok {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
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
pub(crate) fn match_payload(cands: Vec<matcher::MatchCand>) -> serde_json::Value {
    let pick = matcher::pick(&cands);
    let evidence: Vec<_> = cands
        .iter()
        .map(|c| matcher::field_evidence(c, &cands))
        .collect();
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
        // 曲目路径：一次查询不行时，用它从文件名生成别的读法再查
        let rel = matcher::rel_path_of(&conn, req.track_id);
        let (title, artist) = matcher::tag_of(&conn, req.track_id);
        match matcher::query_for(&conn, req.track_id) {
            Ok(q) => (q, rel, title, artist),
            Err(e) => return api_err(StatusCode::BAD_REQUEST, 2, e),
        }
    };
    let (q, rel, title, artist) = q;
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
                let text = title
                    .as_deref()
                    .map(|t| {
                        matcher::search_text_against(conn.as_ref(), &local, t, artist.as_deref())
                    })
                    .unwrap_or_default();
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
        Ok(Ok(cands)) => Json(match_payload(cands)).into_response(),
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
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request as HttpRequest;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tower::ServiceExt;

    fn cand(source: &str, id: &str, title: &str, score: f64) -> matcher::MatchCand {
        matcher::MatchCand {
            source: source.into(),
            release_id: id.into(),
            title: title.into(),
            artist: Some("周杰伦".into()),
            album: None,
            year: None,
            track_count: None,
            score,
            duration_sec: None,
            track_no: None,
            breakdown: None,
        }
    }

    /// 七维都有值的构成：贡献之和等于总分，便于验证 API 口径没改。
    fn full_breakdown(score: f32) -> mt_core::score::ScoreBreakdown {
        mt_core::score::ScoreBreakdown {
            title: score,
            artist: score,
            album: score,
            duration: score,
            track: score,
            trust: score,
            year: score,
            total: score,
            known: [true; 7],
        }
    }

    /// U3 契约：每个候选都带分字段构成（分数 + 权重 + 贡献 + 证据），不是只有一个候选有。
    #[test]
    fn match_payload_exposes_multi_candidate_field_breakdown() {
        let mut first = cand("musicbrainz", "mb1", "晴天", 0.92);
        first.breakdown = Some(full_breakdown(0.92));
        let mut second = cand("qq", "qq1", "晴天", 0.81);
        second.breakdown = Some(full_breakdown(0.81));
        let payload = match_payload(vec![first, second]);

        let items = payload["candidates"].as_array().expect("candidates 数组");
        assert_eq!(items.len(), 2);
        for (item, expected) in items.iter().zip([0.92_f64, 0.81]) {
            let detail = &item["score_breakdown"];
            assert!(
                (detail["total"].as_f64().unwrap_or(-1.0) - expected).abs() < 1e-5,
                "总分沿用候选分：{detail:?}"
            );
            let dims = detail["dimensions"].as_array().expect("dimensions 数组");
            assert_eq!(dims.len(), 7, "七个维度都要暴露：{dims:?}");
            let weight_sum: f64 = dims
                .iter()
                .map(|d| d["weight"].as_f64().unwrap_or(0.0))
                .sum();
            assert!(
                (weight_sum - 1.0).abs() < 1e-5,
                "权重合计仍是 1.0：{weight_sum}"
            );
            let contribution_sum: f64 = dims
                .iter()
                .map(|d| d["contribution"].as_f64().unwrap_or(0.0))
                .sum();
            assert!(
                (contribution_sum - expected).abs() < 1e-4,
                "贡献之和等于总分：{contribution_sum}"
            );
            for d in dims {
                assert!(d["field"].is_string());
                assert!(d["score"].is_number());
                assert!(d["known"].is_boolean());
                assert!(d["evidence"].is_array());
            }
        }
        let title = items[0]["score_breakdown"]["dimensions"]
            .as_array()
            .expect("dimensions")
            .iter()
            .find(|d| d["field"] == "title")
            .expect("标题维度");
        assert!(
            (title["score"].as_f64().unwrap_or(0.0) - 0.92).abs() < 1e-5,
            "标题维度暴露原始相似度：{title:?}"
        );
        assert!(
            title["evidence"]
                .as_array()
                .expect("证据数组")
                .iter()
                .any(|e| e["field"] == "title" && e["agree"] == 1 && e["conflict"] == 0),
            "标题证据来自另一个独立源：{title:?}"
        );
    }

    /// 指纹候选没有七维构成：必须显式为空，不能编造一份分数字段。
    #[test]
    fn match_payload_keeps_absent_breakdown_null() {
        let payload = match_payload(vec![cand("acoustid", "r1", "晴天", 0.98)]);
        let item = &payload["candidates"][0];
        assert!(
            item.as_object()
                .is_some_and(|m| m.contains_key("score_breakdown")),
            "字段必须存在，前端不用猜：{item:?}"
        );
        assert!(item["score_breakdown"].is_null(), "不能编造构成：{item:?}");
        assert_eq!(item["score"].as_f64(), Some(0.98), "旧字段保持不变");
    }

    /// issue #7 契约：/api/match 的每个候选都带来源证据，pick 总带 margin。
    #[test]
    fn match_payload_exposes_evidence_and_margin() {
        let cands = vec![
            cand("musicbrainz", "mb1", "晴天", 0.92),
            cand("qq", "qq1", "晴天", 0.81),
        ];
        let payload = match_payload(cands);
        let items = payload["candidates"].as_array().expect("candidates 数组");
        assert_eq!(items.len(), 2);
        let evidence = items[0]["evidence"].as_array().expect("每个候选带证据");
        assert!(
            evidence
                .iter()
                .any(|e| e["field"] == "title" && e["agree"] == 1 && e["conflict"] == 0),
            "标题被第二个源证实：{evidence:?}"
        );
        assert!(
            payload["pick"]["margin"].is_number(),
            "margin 必须始终可见，不只在不确定的时候"
        );
    }

    /// 把 fmt 输出收进内存的 writer。普通 `with_default` 只作用于当前线程；
    /// worker 线程里打的 warn 另靠 `global_log_capture` 安装的一次性全局 subscriber。
    #[derive(Clone)]
    struct CaptureWriter(Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for CaptureWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// 进程级日志捕获（只安装一次）。
    ///
    /// 开库失败的 warn 现在打在 worker 线程里（R372-01：放到接收侧会因超时丢诊断），
    /// 而 `with_default` 的 dispatcher 是线程局部的，捕获不到 worker 的日志。
    /// 捕获器只收 WARN；并行用例的日志也会落进来，所以每条用例用唯一错误串认领自己那条。
    fn global_log_capture() -> Arc<std::sync::Mutex<Vec<u8>>> {
        static BUF: std::sync::OnceLock<Arc<std::sync::Mutex<Vec<u8>>>> =
            std::sync::OnceLock::new();
        BUF.get_or_init(|| {
            let buf = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
            let writer = buf.clone();
            let subscriber = tracing_subscriber::fmt()
                .with_writer(move || CaptureWriter(writer.clone()))
                .with_max_level(tracing::Level::WARN)
                .with_ansi(false)
                .finish();
            // 若进程里已有别的全局 subscriber，捕获会失效——让依赖它的用例直接红，
            // 而不是静默通过。
            let _ = tracing::subscriber::set_global_default(subscriber);
            buf
        })
        .clone()
    }

    /// issue #365 修法 1：搜索线程独立开库失败 → 按「源关闭 → 跳过」返回空候选
    /// （fail-closed），不置 `mark_busy`，并留下能区分「开库失败」与「用户关闭」的告警。
    ///
    /// 变异鉴别（issue #378 修掉「恒真断言」后的口径）：
    /// - 开库失败分支改成 `Err(..)`：`Ok(空候选)` 断言变红，熔断计数也会从 0 变 1；
    /// - 删掉 `tracing::warn!`：捕获到的日志为空，告警断言变红；
    /// - 失败分支**回退到另一条连接再搜索**：`open` 工厂第 2 次调用会交出一条
    ///   **可用**连接（见下面的注入），所以这种改法能编译过，`search_calls` 断言变红；
    /// - 失败分支**重试开库**（不搜索）：`open_calls` 断言变红（不重试是契约）。
    ///
    /// 注入的 `open` 为什么「先 Err、再给一条可用连接」：故障分支手里若拿不到
    /// 第二条连接，「不得再搜索」就只是类型签名保证的恒真断言（issue #378 /
    /// H-372-1）。让工厂第 2 次调用交出一条真连接，「失败后回退到另一条连接
    /// 再搜索」才是**可编译的真实改坏形态**，断言对它才有鉴别力。
    #[test]
    fn match_mb_leg_open_failure_is_fail_closed_logged_and_keeps_mb_usable() {
        let logs = global_log_capture();
        let token = "injected: R365 immediate open failure";
        let search_calls = Arc::new(AtomicUsize::new(0));
        let busy_calls = Arc::new(AtomicUsize::new(0));
        let open_calls = Arc::new(AtomicUsize::new(0));
        let q = mt_sources::ReleaseQuery {
            title: "晴天".into(),
            artist: Some("周杰伦".into()),
        };

        let (search_probe, busy_probe, open_probe) =
            (search_calls.clone(), busy_calls.clone(), open_calls.clone());
        let out = mb_search_leg_with(
            &q,
            "周杰伦 - 晴天.flac",
            false,
            MB_SEARCH_BUDGET,
            move || {
                let n = open_probe.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    return Err(token.to_string());
                }
                // 第 2 次调用交出一条**可用**连接：这样「失败分支回退到另一条连接
                // 再搜索」才是可编译的真实改坏形态，下面的断言对它才有鉴别力。
                rusqlite::Connection::open_in_memory().map_err(|e| e.to_string())
            },
            move |_conn, _q| -> Result<Vec<matcher::MatchCand>, String> {
                search_probe.fetch_add(1, Ordering::SeqCst);
                Ok(Vec::new())
            },
            move |_secs| {
                busy_probe.fetch_add(1, Ordering::SeqCst);
            },
        );

        // 先断言「不置 busy」：开库失败一旦被当成 MB 连不上，会熔断两分钟，
        // 这是这条分支最危险的静默副作用，比返回结构更该先钉住。
        assert_eq!(
            busy_calls.load(Ordering::SeqCst),
            0,
            "开库失败不是「MB 连不上」，不得触发 mark_busy 熔断"
        );
        // 「不得再搜索」：失败分支若能拿到另一条连接（工厂第 2 次调用会给出一条
        // 可用连接），就必须**不**拿它去搜索——否则等于绕过源开关。这条断言现在
        // 对应一个可编译的真实改坏形态（issue #378），不再是类型签名保证的恒真断言。
        assert_eq!(
            search_calls.load(Ordering::SeqCst),
            0,
            "开库失败时不能再去搜索（否则等于绕过源开关）"
        );
        // 只开一次库：失败分支必须就地 fail-closed，既不重试、也不回退去开第二条连接。
        assert_eq!(
            open_calls.load(Ordering::SeqCst),
            1,
            "开库失败必须就地 fail-closed：只开一次，不重试也不回退到另一条连接"
        );
        let cands = out.expect("开库失败必须按「源关闭 → 跳过」返回 Ok(空候选)，不能变成错误");
        assert!(cands.is_empty(), "fail-closed 不得凭空造候选：{cands:?}");
        let bytes = logs.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        assert!(
            text.contains(token),
            "开库失败必须留诊断（用唯一错误串认领本次的 warn）：{text:?}"
        );
        assert!(
            text.contains("mt_server::match"),
            "告警必须带固定 target 便于检索，实际日志：{text:?}"
        );
        assert!(
            text.contains("开库失败") && text.contains("不是用户在设置里关闭"),
            "告警要说明是开库失败而不是用户关闭，实际日志：{text:?}"
        );
    }

    /// 对照组（变异鉴别）：开库成功时必须真的用这条连接去搜索。
    /// 若把分支改成「恒关闭」（无论开库成败都返回空），本用例变红。
    #[test]
    fn match_mb_leg_searches_on_the_connection_it_opens() {
        let q = mt_sources::ReleaseQuery {
            title: "晴天".into(),
            artist: Some("周杰伦".into()),
        };
        let opened = Arc::new(AtomicUsize::new(0));
        let probe = opened.clone();
        let out = mb_search_leg_with(
            &q,
            "x.flac",
            false,
            MB_SEARCH_BUDGET,
            move || {
                probe.fetch_add(1, Ordering::SeqCst);
                let c = rusqlite::Connection::open_in_memory().map_err(|e| e.to_string())?;
                // 标记表：搜索闭包必须拿到**这一条**连接，而不是别的连接。
                c.execute_batch(
                    "CREATE TABLE marker(v TEXT); INSERT INTO marker VALUES ('leg-open');",
                )
                .map_err(|e| e.to_string())?;
                Ok(c)
            },
            |c, _q| {
                let marker: String = c
                    .query_row("SELECT v FROM marker", [], |r| r.get(0))
                    .map_err(|e| e.to_string())?;
                assert_eq!(marker, "leg-open", "搜索必须使用 open 返回的那条连接");
                Ok(vec![cand("musicbrainz", "rel-leg", "晴天", 0.9)])
            },
            |_secs| panic!("开库成功、搜索正常时不该触发熔断"),
        );

        assert_eq!(
            opened.load(Ordering::SeqCst),
            1,
            "独立连接工厂必须被调用一次"
        );
        let got = out.expect("开库成功、搜索正常时必须原样返回候选");
        assert_eq!(got.len(), 1, "候选必须透传：{got:?}");
        assert_eq!(got[0].release_id, "rel-leg");
    }

    /// R372-01：`open` 慢过预算才失败时，诊断仍必须留下。
    ///
    /// 缺陷形态：warn 若打在接收侧，预算一到调用方先走 `Err(_)` 超时分支，
    /// `ConfigDbUnavailable` 被丢弃 ⇒ 用户只看到「MusicBrainz 超时」+ `mark_busy(120)`，
    /// 日志为空。这里用 50ms 预算 + 150ms 才失败的 open 复现该边界（不真等 8 秒）。
    ///
    /// 变异鉴别：
    /// - 删掉 worker 内的 warn：本用例红（日志里没有本次的唯一错误串）；
    /// - 把 warn 挪回接收侧：超时分支先返回，worker 的失败结果没人收，本用例红。
    #[test]
    fn match_mb_leg_slow_open_failure_still_warns_after_receiver_timeout() {
        let logs = global_log_capture();
        let token = "injected: R372-01 slow open failure";
        let q = mt_sources::ReleaseQuery {
            title: "晴天".into(),
            artist: Some("周杰伦".into()),
        };
        let out = mb_search_leg_with(
            &q,
            "x.flac",
            false,
            std::time::Duration::from_millis(50),
            move || {
                std::thread::sleep(std::time::Duration::from_millis(150));
                Err(token.to_string())
            },
            |_conn, _q| -> Result<Vec<matcher::MatchCand>, String> {
                panic!("开库失败时不得搜索")
            },
            |_secs| {},
        );
        assert!(
            matches!(out, Err(ref e) if e.contains("超时")),
            "调用方必须先命中超时分支（这正是旧实现丢诊断的路径）：{out:?}"
        );

        // worker 在 150ms 后才失败并打日志；轮询等它，不固定睡。
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let text = loop {
            let bytes = logs.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let text = String::from_utf8_lossy(&bytes).into_owned();
            if text.contains(token) || std::time::Instant::now() > deadline {
                break text;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        assert!(
            text.contains(token),
            "开库失败即使晚于预算也必须留诊断（warn 要打在失败发生点）：{text:?}"
        );
        assert!(
            text.contains("mt_server::match"),
            "慢开库失败的告警也必须带 target：{text:?}"
        );
    }

    /// issue #365 关联项：`/api/match` 在 MB 关闭时保持既有 409（code=2）语义，
    /// 且不进入搜索线程。这里走真实 router + 真实 handler，钉住现状。
    #[tokio::test]
    async fn match_returns_409_when_mb_disabled() {
        let dir = std::env::current_dir()
            .expect("current_dir")
            .join("target/tmp-test/mt-server-match-409");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create fixture dir");
        let db_path = dir.join("t.db");
        let conn = mt_db::open_migrated(&db_path).expect("migrated db");
        let mut list = crate::sources::defaults();
        list.iter_mut()
            .find(|s| s.id == "musicbrainz")
            .expect("defaults 含 MusicBrainz")
            .enabled = false;
        crate::sources::save(&conn, &list).expect("save sources");
        let db = Arc::new(std::sync::Mutex::new(conn));
        let state = AppState {
            data_dir: dir.clone(),
            db_path,
            music_dir: None,
            read_only: false,
            db: db.clone(),
            auth: Arc::new(Auth::new(Some("t".into()), None, false)),
            jobs: crate::JobHub::new(db),
            cancel: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        };
        let res = crate::routes::build(state)
            .oneshot(
                HttpRequest::post("/api/match")
                    .header("authorization", "Bearer t")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"track_id":1}"#))
                    .expect("request"),
            )
            .await
            .expect("response");

        assert_eq!(
            res.status(),
            StatusCode::CONFLICT,
            "MB 关闭必须保持既有 409，而不是 200 空候选或 5xx"
        );
        let body = to_bytes(res.into_body(), 1_000_000)
            .await
            .expect("body bytes");
        let json: serde_json::Value = serde_json::from_slice(&body).expect("JSON 错误体");
        assert_eq!(json["code"], 2, "既有错误码要保持：{json:?}");
        assert!(
            json["message"]
                .as_str()
                .is_some_and(|m| m.contains("MusicBrainz")),
            "错误信息要指出是 MB 源被禁用：{json:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 预算覆盖的串行锁（R399-L1，仅测试态）：`millis()` 取到后存进守卫，
    /// 守卫析构时（字段析构）释放。并发使用者在这里排队，而不是在彼此的
    /// 超时窗口里覆盖预算。锁中毒说明上一个持有者在 `millis()` 的 panic 里
    /// unwind，用 `into_inner` 恢复，与 `crate::musicbrainz::busy_state_guard`
    /// 同一口径。
    static SEARCH_BUDGET_OVERRIDE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// 测试用搜索腿预算覆盖（RAII 恢复）。只有走真实 router 的那条用例需要它。
    /// R399-L1：`millis()` 先取进程级串行锁并把它存进守卫，因此并发使用者会
    /// 排队。R399-M2：静态值用 CAS 从 0 占用，占不到就响亮失败且不改写静态。
    struct SearchBudgetOverride {
        prev: u64,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    impl SearchBudgetOverride {
        fn millis(ms: u64) -> Self {
            // 先取串行锁（R399-L1）：并发使用者在这里排队，不会在别人的超时
            // 窗口里覆盖预算。锁中毒时恢复内部值继续——与 busy_state_guard 同口径。
            // 注意：这把锁不可重入，同一线程再取第二个守卫会阻塞（死锁），所以误用
            // 路径由下面的用例直接占住静态来验，而不是真的持两个守卫。
            let lock = SEARCH_BUDGET_OVERRIDE_LOCK
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            // 再 CAS 占位（R399-M2）：`swap` 会先写再断言，误用路径上第一个使用者
            // 的 60000 已被改成 1000，而误用者没有 RAII 实例，静态要等前者的
            // `Drop` 才回到 0。CAS 失败时静态原样保留，只 panic 报出当前占用值。
            let prev = MB_SEARCH_BUDGET_OVERRIDE_MS
                .compare_exchange(0, ms, Ordering::SeqCst, Ordering::SeqCst)
                .unwrap_or_else(|cur| {
                    panic!(
                        "搜索腿预算覆盖已被 {cur}ms 占用：同一时刻只允许一个使用者\
                         （否则并发用例会在彼此的超时窗口里跑）"
                    )
                });
            Self { prev, _lock: lock }
        }
    }

    impl Drop for SearchBudgetOverride {
        fn drop(&mut self) {
            // 先写回旧值，再由字段析构释放串行锁（`Drop::drop` 跑在字段之前）。
            MB_SEARCH_BUDGET_OVERRIDE_MS.store(self.prev, Ordering::SeqCst);
        }
    }

    /// issue #395 / R399-M2：预算覆盖是**进程级**的测试状态。静态已被占用时，CAS
    /// 必须**失败且不改写**前者的值——`swap` 在断言之前时，误用动作本身会把 60000
    /// 改成 1000，而误用者没有 RAII 实例，静态要等第一个使用者的 `Drop` 才回到 0：
    /// 保护反而破坏了被保护的状态。
    ///
    /// 这里把静态直接占成 60000ms，模拟「前一个使用者的值尚未恢复」，再取一次
    /// 覆盖。注意口径（评审 BM-L2）：**真实**的并发第二使用者不会走到这条分支——
    /// 它会在串行锁上排队，等前一个守卫 `Drop` 把静态复位后 CAS 成功（安全但不
    /// 响亮）；同线程重复获取则是阻塞而不是 panic。本用例覆盖的是「静态已被占用
    /// 时 CAS 失败」这条分支：失败是响亮的，且失败路径没有改写静态。
    ///
    /// 与 `match_open_failure_on_real_route_...` 串行：两者都持
    /// `busy_state_guard()`（那条用例本来就用它独占进程级熔断状态）。本用例直接
    /// 写静态、绕过了 `SearchBudgetOverride` 的串行锁，所以仍需这把守卫把它和
    /// 真正持守卫的用例隔开，否则它可能撞上一个尚未恢复的值。
    #[test]
    fn cas_failure_keeps_the_occupied_budget_value_intact() {
        let _busy = crate::musicbrainz::busy_state_guard();
        // 占位用 RAII 复位：断言失败或 panic 时也把静态还原成 0，不污染后续用例。
        struct Occupied;
        impl Drop for Occupied {
            fn drop(&mut self) {
                MB_SEARCH_BUDGET_OVERRIDE_MS.store(0, Ordering::SeqCst);
            }
        }
        let _occupied = Occupied;
        MB_SEARCH_BUDGET_OVERRIDE_MS.store(60_000, Ordering::SeqCst);

        let second = std::panic::catch_unwind(|| SearchBudgetOverride::millis(1_000));
        let payload = match second {
            Ok(_) => panic!("第二个预算覆盖使用者必须立刻失败，而不是静默覆盖前者的值"),
            Err(payload) => payload,
        };
        let msg = payload
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| payload.downcast_ref::<&str>().copied())
            .unwrap_or("<非字符串 panic>");
        assert!(
            msg.contains("60000"),
            "失败信息要指出当前已被占用的值：{msg:?}"
        );
        assert_eq!(
            MB_SEARCH_BUDGET_OVERRIDE_MS.load(Ordering::SeqCst),
            60_000,
            "失败的第二使用者不得覆盖第一个使用者的预算值（先 swap 再断言会留下 1000）"
        );
    }

    /// R399-L1：静态是进程级状态，覆盖作用域结束后必须回到 0（= 用生产常量），
    /// 否则后续用例会继承一个假的预算值。顺带钉住串行锁确实在整个作用域内被持有，
    /// 而不是只在 `millis()` 里短暂取放。
    ///
    /// 与另外两条覆盖用例串行：`busy_state_guard` 让本用例与直接写静态的误用
    /// 用例、以及走真实 router 的那条用例不会互相踩（获取顺序固定为
    /// `busy_state_guard` → 预算串行锁）。
    #[test]
    fn search_budget_override_restores_static_to_zero_after_scope() {
        let _busy = crate::musicbrainz::busy_state_guard();
        {
            let _budget = SearchBudgetOverride::millis(60_000);
            assert_eq!(
                MB_SEARCH_BUDGET_OVERRIDE_MS.load(Ordering::SeqCst),
                60_000,
                "覆盖作用域内静态应是指定值"
            );
            assert!(
                matches!(
                    SEARCH_BUDGET_OVERRIDE_LOCK.try_lock(),
                    Err(std::sync::TryLockError::WouldBlock)
                ),
                "守卫必须在整个作用域内持有串行锁（被占用的具体形态必须是 WouldBlock，\
                 不能把中毒误当成本用例要钉的「被持有」），否则并发使用者会互相覆盖"
            );
        }
        assert_eq!(
            MB_SEARCH_BUDGET_OVERRIDE_MS.load(Ordering::SeqCst),
            0,
            "覆盖作用域结束后必须恢复成 0，否则后续用例会继承一个假的预算"
        );
    }

    /// M-372-2（接线无测试）：`mb_search_leg_with` 的几条用例都直接调私有函数
    /// 并注入假实现；真正的接线在 `api_match`（`mt_db::open(&db_path)` /
    /// `matcher::search` / `mark_busy`）。接线接错时那些用例仍全绿，
    /// 所以这里补一条走**真实 router** 的用例。
    ///
    /// 场景：`st.db` 正常（源开关、标签都读得到），只有 `db_path` 指向打不开的
    /// 路径 ⇒ 搜索腿开库失败 ⇒ fail-closed ⇒ **200 + 空候选**，
    /// 不能是 502（`Err` 会被当成「MB 连不上」→ 熔断两分钟）或 5xx。
    ///
    /// R382-01（评审变异 M8）：只看响应码**分不清**「fail-closed 生效」与
    /// 「MB 腿整条没接」——把整条腿删掉，请求照样是 200 + 空候选。所以这里
    /// 还要断言 fail-closed 的 `warn!` 真的由**本请求**打出：错误串里嵌入
    /// 唯一 token（放在库路径里，`mt-db::with_path` 会把路径带进错误串），
    /// 用它认领自己那条日志，不依赖用例执行顺序。
    #[tokio::test]
    async fn match_open_failure_on_real_route_returns_200_with_empty_candidates() {
        // 熔断状态是**进程级**的：503 用例会把 `BUSY_UNTIL` 写上 60 秒，
        // 那样这条请求会走「MB 繁忙」分支变成 502。独占并复位它。
        // 注意：本守卫持的是 `!Send` 的 `std::sync::MutexGuard`，只适用于
        // current-thread 的 `#[tokio::test]`（改成 multi_thread 需换
        // `tokio::sync::Mutex` 或 `blocking_lock`，见 `busy_state_guard`）。
        let _busy = crate::musicbrainz::busy_state_guard();
        // R382-06：这条用例走真实 router，没有预算注入点，只能吃生产常量 8 秒。
        // Windows bind mount + 并发负载下 worker 偶尔超过 8 秒才把结果送回，请求
        // 就命中 `recv_timeout` 超时分支变成 502（还 `mark_busy(120)`），门禁随机变红。
        // 把预算放大到 60 秒：调度延迟不再左右结论，而「开库失败 ⇒ 200 + 空候选 +
        // 本请求 token 的 warn」这些断言一条不少。
        let _budget = SearchBudgetOverride::millis(60_000);
        let logs = global_log_capture();
        // 唯一串：进库路径 → 进开库失败的错误串 → 进 warn 的 `error=` 字段。
        let token = "R382-01 open-failure marker";

        let dir = std::env::current_dir()
            .expect("current_dir")
            .join("target/tmp-test/mt-server-match-open-failure");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create fixture dir");
        // 打不开的库路径：父目录正常，**这条路径本身是个目录** ⇒
        // `Connection::open` 返回 unable to open database file，
        // `mt_db::open` 再用 `with_path` 把路径拼进错误串（真实形态：磁盘/权限/锁住）。
        let db_path = dir.join(format!("{token}.db"));
        std::fs::create_dir_all(&db_path).expect("db_path as a directory");

        // 共享连接正常：源开关（默认 MB 开）与标签都读得到。
        let conn = mt_db::open_migrated(dir.join("real.db")).expect("migrated db");
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
            [],
        )
        .expect("library");
        conn.execute(
            "INSERT INTO track (id, library_id, path_key, rel_path)
             VALUES (1, 1, 'k', '周杰伦 - 晴天.flac')",
            [],
        )
        .expect("track");
        conn.execute(
            "INSERT INTO tag (track_id, title, artist) VALUES (1, '晴天', '周杰伦')",
            [],
        )
        .expect("tag");
        let db = Arc::new(std::sync::Mutex::new(conn));
        let state = AppState {
            data_dir: dir.clone(),
            db_path,
            music_dir: None,
            read_only: false,
            db: db.clone(),
            auth: Arc::new(Auth::new(Some("t".into()), None, false)),
            jobs: crate::JobHub::new(db),
            cancel: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        };
        let res = crate::routes::build(state)
            .oneshot(
                HttpRequest::post("/api/match")
                    .header("authorization", "Bearer t")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"track_id":1}"#))
                    .expect("request"),
            )
            .await
            .expect("response");

        assert_eq!(
            res.status(),
            StatusCode::OK,
            "开库失败必须 fail-closed 成 200 + 空候选，不能是 502（当成 MB 连不上）或 5xx"
        );
        let body = to_bytes(res.into_body(), 1_000_000)
            .await
            .expect("body bytes");
        let json: serde_json::Value = serde_json::from_slice(&body).expect("JSON 错误体");
        assert_eq!(
            json["candidates"].as_array().map(|a| a.len()),
            Some(0),
            "开库失败不得凭空造候选：{json:?}"
        );
        // R382-01：响应码之外还要钉住「这条腿真的被调用过、并且真的开库失败」。
        // 评审变异 M8 把整条 MB 腿删掉后，上面两条断言仍然是绿的。
        let bytes = logs.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        assert!(
            text.contains(token),
            "本请求必须真的发生开库失败并留下 fail-closed 诊断（token 在错误串里），\
             否则「fail-closed 生效」与「MB 腿整条没接」不可区分：{text:?}"
        );
        // #393 / #399：不能只对整个 `text` 做子串匹配，也不能只对单行做**无边界**
        // 子串匹配。`mt_server::matcher`（matcher 的默认 target）与
        // `mt_server::match` 互为前缀，两者都满足 `contains("mt_server::match")`，
        // 所以断言必须带上 tracing fmt 的 `target:` 边界（输出形如
        // `WARN mt_server::match: <message>`，只有真正的 target 才紧接冒号）。
        // 先按 token 认领**本请求那一行**，再要求同一行带 target 边界与文案。
        // 上面的 token 断言已保证至少一行含 token（token 不含换行），所以这里的
        // `find` 不可能落空；`unwrap_or_default` 只为不重复 panic 信息（F399-02）。
        let hit = text
            .lines()
            .find(|line| line.contains(token))
            .unwrap_or_default();
        assert!(
            hit.contains("mt_server::match:") && hit.contains("开库失败"),
            "诊断必须来自搜索腿：认领到的那一行（含本请求 token）必须带 target \
             `mt_server::match:`（含冒号边界）与文案「开库失败」：{hit:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
