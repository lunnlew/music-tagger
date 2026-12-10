//! 指纹（fingerprint）域：AcoustID / Discogs 配置、指纹与标签补全状态。
//!
//! 从 lib.rs 原样搬迁（T98）：函数体逐字未动。

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use rusqlite::params;
use serde::Deserialize;

use crate::AppState;
use crate::acoustid;
use crate::api_err;
use crate::discogssource;

pub(crate) async fn api_acoustid_config_get(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let cfg = acoustid::load(&conn);
    Json(serde_json::json!({
        "enabled": cfg.enabled,
        "has_key": !cfg.api_key.trim().is_empty(),
        // env = 由环境变量提供（界面改动不会覆盖），db = 存在数据库里
        "source": acoustid::config_source(&conn),
        // 只回显尾部 4 位，避免密钥泄漏到前端日志
        "key_hint": if cfg.api_key.len() > 4 {
            format!("…{}", &cfg.api_key[cfg.api_key.len() - 4..])
        } else if cfg.api_key.is_empty() {
            String::new()
        } else {
            "…".to_string()
        },
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct DiscogsTestReq {
    /// 要试查的专辑名
    title: String,
    #[serde(default)]
    artist: Option<String>,
}

/// 连接测试的探测逻辑：单独抽出，便于注入假客户端回归「共享缓存不得短路探测」。
fn discogs_probe(
    client: Box<dyn mt_sources::HttpGet>,
    token: String,
    title: String,
    artist: Option<String>,
) -> Result<(Vec<mt_sources::Candidate>, Option<mt_sources::Candidate>), mt_sources::SourceError> {
    // 连接测试必须反映此刻的服务/凭据状态：不读也不写 7 天 TTL 的共享缓存。
    let dg = mt_sources::Discogs::with_client_no_cache(
        client,
        "https://api.discogs.com".to_string(),
        mt_sources::DISCOGS_USER_AGENT.to_string(),
        Some(token),
    );
    let q = mt_sources::DiscogsQuery { title, artist };
    dg.search_release(&q).map(|cands| {
        // 用与正式刮削相同的评分挑最佳，避免"第一条"误导用户
        let best = discogssource::pick_best(&q.title, q.artist.as_deref(), &cands);
        (cands, best)
    })
}

/// 测试连接：用给定标题/艺术家真查一次 Discogs，返回是否可用与首条结果。
/// 设置页的「测试连接」按钮用它，避免用户只能靠批量刮削试错。
pub(crate) async fn api_discogs_test(
    State(st): State<AppState>,
    Json(req): Json<DiscogsTestReq>,
) -> Response {
    let cfg = {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        discogssource::load(&conn)
    };
    if !cfg.enabled {
        return api_err(StatusCode::BAD_REQUEST, 2, "Discogs 未启用：先打开开关");
    }
    if cfg.token.trim().is_empty() {
        return api_err(
            StatusCode::BAD_REQUEST,
            2,
            "没有配置 Discogs token（在 .env 设 MT_DISCOGS_KEY，或到设置页填写）",
        );
    }
    let out = tokio::task::spawn_blocking(move || {
        discogs_probe(
            Box::new(crate::config::client_discogs()),
            cfg.token,
            req.title,
            req.artist,
        )
    })
    .await;
    match out {
        Ok(Ok((cands, best))) => {
            let first = best.as_ref().or_else(|| cands.first());
            Json(serde_json::json!({
                "ok": true,
                "count": cands.len(),
                // best = 按标题/艺术家相似度评分后的最佳；无合格匹配时为 null
                "best_matched": best.is_some(),
                "first": first.map(|c| serde_json::json!({
                    "release_id": c.release_id,
                    "title": c.title,
                    "artist": c.artist,
                    "year": c.year,
                    "label": c.extra.get("label"),
                    "country": c.extra.get("country"),
                })),
            }))
            .into_response()
        }
        Ok(Err(e)) => api_err(StatusCode::BAD_GATEWAY, 3, e.to_string()),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

pub(crate) async fn api_discogs_config_get(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let cfg = discogssource::load(&conn);
    let token = cfg.token;
    // 开关以**统一判定**为准（`config::source_enabled`）——运行时请求门闩
    // `discogssource::lookup()` 读的就是这一份。若这里改用 `cfg.enabled`
    // （`resolve()` 里 `unwrap_or(false)` 折过的值），界面上的勾选框可能显示
    // 「关」而运行时其实开着 Discogs——界面与实际行为分叉（#338 残余 2）。
    let enabled = crate::config::source_enabled(&conn, "discogs").unwrap_or(cfg.enabled);
    Json(serde_json::json!({
        "enabled": enabled,
        "has_key": !token.trim().is_empty(),
        // issue #338：四档状态（未配置 key / 用户显式关掉 / 从没动过开关 / 可用），
        // 设置页按它给正确文案——「从没动过」不得说成「已在设置中关闭」。
        "state": discogssource::source_state(&conn).as_str(),
        // env = 来自环境变量 MT_DISCOGS_KEY（界面填 key 会覆盖），db = 存在数据库
        "source": discogssource::config_source(&conn),
        // 只回显末尾 4 位
        "key_hint": if token.len() > 4 {
            format!("…{}", &token[token.len() - 4..])
        } else if token.is_empty() {
            String::new()
        } else {
            "…".to_string()
        },
        // 官方约定：User-Agent 必填；认证后 60 次/分钟
        "rate_limit": "60/min（已认证）",
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct DiscogsConfigReq {
    enabled: bool,
    /// 留空表示不修改已保存的 token
    #[serde(default)]
    token: String,
}

pub(crate) async fn api_discogs_config_put(
    State(st): State<AppState>,
    Json(req): Json<DiscogsConfigReq>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let mut cfg = discogssource::load(&conn);
    cfg.enabled = req.enabled;
    if !req.token.trim().is_empty() {
        cfg.token = req.token.trim().to_string();
    }
    match discogssource::save(&conn, &cfg) {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct AcoustidConfigReq {
    enabled: bool,
    /// 留空表示不修改已保存的 key
    #[serde(default)]
    api_key: String,
}

pub(crate) async fn api_acoustid_config_put(
    State(st): State<AppState>,
    Json(req): Json<AcoustidConfigReq>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let mut cfg = acoustid::load(&conn);
    cfg.enabled = req.enabled;
    if !req.api_key.trim().is_empty() {
        cfg.api_key = req.api_key.trim().to_string();
    }
    match acoustid::save(&conn, &cfg) {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 后台补标签的进度：曲目总数、已有标签数、还差多少。
///
/// 曲库扫描只建索引，标签由 backfill worker 在后台补——用户要能看见这一段。
pub(crate) async fn api_tag_backfill_state(State(st): State<AppState>) -> Response {
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用");
    };
    let total: i64 = conn
        .query_row("SELECT count(*) FROM track", [], |r| r.get(0))
        .unwrap_or(0);
    // 口径与 backfill worker 的取活条件**逐字一致**（`lib.rs` 的 batch 查询）：
    // 没有 tag 行、只有文件名推断、或用户点了「复检」；排除已知读不出格式；
    // 已经确认「文件没有内嵌标签」的不再算待办（除非用户要求复检）。
    //
    // 以前漏了最后一条：worker 永久跳过 `NoEmbeddedTags`，状态接口却把它们
    // 一直算在 pending 里 —— 进度卡死在「0 done / X pending」，用户以为任务挂了。
    let pending: i64 = conn
        .query_row(
            "SELECT count(*) FROM track t
             LEFT JOIN tag g ON g.track_id = t.id
             WHERE (g.track_id IS NULL
                    OR coalesce(g.extras_json,'') LIKE '%InferredFrom%'
                    OR coalesce(g.extras_json,'') LIKE '%RecheckRequested%')
               AND coalesce(g.extras_json,'') NOT LIKE '%UnreadableFormat%'
               AND (coalesce(g.extras_json,'') NOT LIKE '%NoEmbeddedTags%'
                    OR coalesce(g.extras_json,'') LIKE '%RecheckRequested%')",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    Json(serde_json::json!({
        "total": total,
        "pending": pending,
        "done": (total - pending).max(0),
    }))
    .into_response()
}

pub(crate) async fn api_fp_state(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match crate::fingerprint::state(&conn) {
        Ok(s) => Json(s).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

pub(crate) async fn api_fp_rescan(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match crate::fingerprint::enqueue_all(&conn) {
        Ok(n) => Json(serde_json::json!({ "ok": true, "queued": n })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 交互式接受后的收尾：把建议标成 **accepted**（已接受，写库未写盘；区别于忽略）。
///
/// 之前叫 mark-applied 且记 `applied`——那是「接受即写文件」旧语义的产物。
/// ADR-0001 之后：接受只写数据库，`applied` 保留原义「文件已写入」，
/// 由「写入文件」动作（/api/write-file/apply）标记。
pub(crate) async fn api_scrape_mark_accepted(
    State(st): State<AppState>,
    Json(req): Json<serde_json::Value>,
) -> Response {
    // 只翻建议行的状态，不碰音频文件 → 只读挂载下放行（ADR-0003 / #574 A）。
    let Some(track_id) = req.get("track_id").and_then(|v| v.as_i64()) else {
        return api_err(StatusCode::BAD_REQUEST, 2, "缺少 track_id");
    };
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match conn.execute(
        "UPDATE scrape_proposal SET status = 'accepted', updated_at = unixepoch()
         WHERE track_id = ?1",
        params![track_id],
    ) {
        Ok(_) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mt_sources::http::HttpError;
    use mt_sources::{Discogs, DiscogsQuery, HttpGet};

    struct Canned {
        body: String,
    }

    impl HttpGet for Canned {
        fn get(&self, _url: &str, _headers: &[(&str, &str)]) -> Result<String, HttpError> {
            Ok(self.body.clone())
        }
    }

    /// 401 = token 被撤销；确定性错误不重试，探测应立即观察到失败。
    struct Unauthorized;

    impl HttpGet for Unauthorized {
        fn get(&self, _url: &str, _headers: &[(&str, &str)]) -> Result<String, HttpError> {
            Err(HttpError::Status(401))
        }
    }

    /// 回归 R16-F84-2 / issue #169：共享缓存里已有成功结果，也不能让「测试连接」误报成功。
    #[test]
    fn discogs_probe_does_not_short_circuit_on_seeded_shared_cache() {
        let token = "nocache-probe-revoked-token";
        let title = "NocacheProbeUniqueTitle";
        // 必须与 discogs_probe 的 base 一致：缓存键是 token 指纹 + 完整 URL。
        let base = "https://api.discogs.com";

        // 前置：用普通（带共享缓存）客户端把一次成功结果写进进程级缓存。
        let seeder = Discogs::with_client(
            Box::new(Canned {
                body: r#"{"results":[{"id":1,"title":"A - NocacheProbeUniqueTitle"}]}"#.into(),
            }),
            base.to_string(),
            "ua".into(),
            Some(token.into()),
        );
        let seeded = seeder
            .search_release(&DiscogsQuery {
                title: title.into(),
                artist: None,
            })
            .expect("前置条件：成功响应应写入共享缓存");
        assert_eq!(seeded.len(), 1, "前置条件：共享缓存里应有成功结果");

        // 对照：同 token + 同查询下，带缓存的客户端确实能读到刚才那条成功结果，
        // 证明缓存条目在探测使用的键上可达——否则下面的断言可能因键漂移而空过。
        let cached = Discogs::with_client(
            Box::new(Unauthorized),
            base.to_string(),
            "ua".into(),
            Some(token.into()),
        );
        let control = cached
            .search_release(&DiscogsQuery {
                title: title.into(),
                artist: None,
            })
            .expect("对照：同键的带缓存客户端应读到共享缓存的成功结果");
        assert_eq!(control.len(), 1, "对照：共享缓存条目必须在探测键上可达");

        // 连接测试：同一 token + 同一查询，但此刻 Discogs 返回 401（token 已撤销）。
        let probed = discogs_probe(Box::new(Unauthorized), token.into(), title.into(), None);
        assert!(
            probed.is_err(),
            "共享缓存的成功结果不得短路连接测试，应观察到当前失败：{probed:?}"
        );
    }
}
