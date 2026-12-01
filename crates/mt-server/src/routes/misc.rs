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
    let stalled: Vec<String> = ["fp", "tags", "scrape"]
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
    let ok = db_ok && db_ms < 1000 && stalled.is_empty();
    let body = serde_json::json!({
        "ok": ok,
        "status": if ok { "ok" } else { "degraded" },
        "version": env!("CARGO_PKG_VERSION"),
        "read_only": st.read_only,
        "db_ok": db_ok,
        "db_ms": db_ms,
        "workers_age_secs": workers,
        "stalled": stalled,
        "shutting_down": shutting_down(),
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

pub(crate) async fn login(State(st): State<AppState>, Json(req): Json<LoginRequest>) -> Response {
    match st.auth.issue_session(&req.password) {
        Some(tok) => (
            StatusCode::OK,
            [(axum::http::header::SET_COOKIE, Auth::cookie_header(&tok))],
            Json(serde_json::json!({ "ok": true })),
        )
            .into_response(),
        None => api_err(StatusCode::UNAUTHORIZED, 1, "密码不正确"),
    }
}

pub(crate) async fn api_export(State(st): State<AppState>, Json(req): Json<ExportReq>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let body = match req.format.as_str() {
        "csv" => io::export_csv(&conn, io::CSV_FIELDS).map_err(|e| e.to_string()),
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
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝写入");
    }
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
        let mb = if mb_busy {
            Err("MusicBrainz 繁忙（跳过）".to_string())
        } else {
            // 硬预算 8 秒：MB 不可达时它的重试能拖到 80 秒，不能让它把请求拖死。
            // 超时后那个线程自己会结束（结果没人收），这里直接转文本源。
            let (tx, rx) = std::sync::mpsc::channel();
            let (q2, rel2, mb_db) = (q.clone(), rel.clone(), db_path.clone());
            std::thread::spawn(move || {
                // 门闩在搜索入口：MB 关闭时 `search_gated_with` 在构造客户端之前就返回
                // 空候选（源关闭 = 跳过），这条线程不会产生任何 MB 请求（#102 AC1）。
                let out = match mt_db::open(&mb_db) {
                    Ok(c) => matcher::search_multi(&q2, &rel2, &mut |qq| matcher::search(&c, qq)),
                    // 配置库打不开就无从核对开关：按「源关闭 → 跳过」处理（fail-closed，
                    // 与 `matcher::text_source_on(None, ..)` 同一口径），不猜「开」。
                    // 返回空候选而不是 Err：Err 会被下面当成「MB 连不上」并
                    // `mark_busy(120)`，等于配置库抖动一次就把 MB 熔断两分钟。
                    Err(e) => {
                        tracing::warn!(error = %e, "配置库不可用，MusicBrainz 按关闭处理");
                        Ok(Vec::new())
                    }
                };
                let _ = tx.send(out);
            });
            match rx.recv_timeout(std::time::Duration::from_secs(8)) {
                Ok(Ok(c)) => Ok(c),
                Ok(Err(e)) => {
                    // 连不上不算「没结果」：标一段时间繁忙，后续请求直接走文本源，
                    // 免得每个曲目都白等一次超时
                    if !e.contains("无结果") && !e.contains("no result") {
                        crate::musicbrainz::mark_busy(120);
                    }
                    Err(e)
                }
                Err(_) => {
                    crate::musicbrainz::mark_busy(120);
                    Err("MusicBrainz 超时（8 秒）".to_string())
                }
            }
        };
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
}
