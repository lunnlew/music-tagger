//! 配置 / 数据源 / 代理的 HTTP handlers。
//!
//! 从 lib.rs 原样搬迁（T97）：函数体逐字未动，只把 handler 改为
//! `pub(crate)` 供 router 引用；`api_err` 等私有项对后代模块天然可见，
//! 无需任何可见性放宽。

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use serde::{Deserialize, Serialize};

use crate::{AppState, api_err, config, discogssource, sources};

#[derive(Debug, Deserialize)]
pub(crate) struct SourcesPutReq {
    pub(crate) sources: Vec<sources::SourceInfo>,
}

/// 构造统一源注册表（M1）。
///
/// 这里只登记「元数据类」源；封面/指纹源在描述符层已定义，
/// 但它们的检索入口与元数据源不同，下一片再接。
pub(crate) fn build_source_registry(
    conn: &rusqlite::Connection,
) -> mt_sources::provider::SourceRegistry {
    use mt_sources::provider::{DiscogsSource, ITunesSource, MusicBrainzSource, SourceRegistry};
    let mut reg = SourceRegistry::new();
    reg.register(Box::new(MusicBrainzSource::with_factory(|| {
        Box::new(mt_sources::UreqClient::for_source("coverart"))
    })));
    reg.register(Box::new(ITunesSource::with_factory(|| {
        Box::new(mt_sources::UreqClient::default())
    })));
    let dg_cfg = discogssource::load(conn);
    let dg_token = if dg_cfg.token.trim().is_empty() {
        None
    } else {
        Some(dg_cfg.token)
    };
    reg.register(Box::new(
        DiscogsSource::with_factory(|| Box::new(mt_sources::UreqClient::default()))
            .with_token(dg_token)
            // issue #14：开关状态要跟 token 一起进适配器，否则「有 key 但关掉」
            // 在 /api/sources/providers 里仍显示为可用。
            .with_enabled(dg_cfg.enabled),
    ));
    reg
}

/// 统一源清单：描述符 + 是否可用 + 不可用原因 + 健康状态。
#[derive(Debug, Serialize)]
struct SourceProviderView {
    id: String,
    name: String,
    kind: String,
    requires_key: bool,
    rate_per_sec: f64,
    homepage: String,
    enabled: bool,
    unavailable_reason: Option<String>,
}

pub(crate) async fn api_source_providers(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let reg = build_source_registry(&conn);
    // 用适配器的真实状态，而不是写死 enabled=true / unavailable_reason=None：
    // 没 token 的 Discogs 必须在清单里如实显示为不可用（issue #14）。
    let items: Vec<SourceProviderView> = reg
        .provider_statuses()
        .into_iter()
        .map(|s| SourceProviderView {
            id: s.descriptor.id.to_string(),
            name: s.descriptor.name.to_string(),
            kind: format!("{:?}", s.descriptor.kind),
            requires_key: s.descriptor.requires_key,
            rate_per_sec: s.descriptor.rate_per_sec,
            homepage: s.descriptor.homepage.to_string(),
            enabled: s.enabled,
            unavailable_reason: s.unavailable_reason,
        })
        .collect();
    Json(serde_json::json!({ "ok": true, "items": items })).into_response()
}

/// 每源代理配置（界面优先于环境变量）。
pub(crate) async fn api_proxy_get(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let items: Vec<serde_json::Value> = config::PROXY_SOURCES
        .iter()
        .map(|(id, name)| {
            serde_json::json!({
                "id": id,
                "name": name,
                "proxy": config::proxy_of(&conn, id),
            })
        })
        .collect();
    Json(serde_json::json!({ "items": items })).into_response()
}

#[derive(Debug, serde::Deserialize)]
pub(crate) struct ProxyPutReq {
    id: String,
    /// null / 空串 = 清除，回落环境变量
    #[serde(default)]
    proxy: Option<String>,
}

pub(crate) async fn api_proxy_put(
    State(st): State<AppState>,
    Json(req): Json<ProxyPutReq>,
) -> Response {
    if !config::PROXY_SOURCES.iter().any(|(id, _)| *id == req.id) {
        return api_err(
            StatusCode::BAD_REQUEST,
            2,
            format!("未知数据源: {}", req.id),
        );
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match config::save_proxy(&conn, &req.id, req.proxy.as_deref()) {
        Ok(()) => {
            config::apply_proxy(&conn);
            tracing::info!(target: "mt_server::config", source = %req.id,
                proxy = ?req.proxy, "proxy: 已更新");
            Json(serde_json::json!({ "ok": true, "proxy": config::proxy_of(&conn, &req.id) }))
                .into_response()
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 全部配置项现值（含来源 ui/env/default）。
pub(crate) async fn api_config_get(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    Json(serde_json::json!({ "items": config::snapshot(&conn) })).into_response()
}

#[derive(Debug, serde::Deserialize)]
pub(crate) struct ConfigPutReq {
    key: String,
    /// null / 空串 = 清除界面值，回落环境变量或默认
    #[serde(default)]
    value: Option<String>,
}

pub(crate) async fn api_config_put(
    State(st): State<AppState>,
    Json(req): Json<ConfigPutReq>,
) -> Response {
    if config::find(&req.key).is_none() {
        return api_err(
            StatusCode::BAD_REQUEST,
            2,
            format!("未知配置项: {}", req.key),
        );
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match config::save(&conn, &req.key, req.value.as_deref()) {
        Ok(()) => {
            // 立刻刷新运行期缓存：非"需重启"的项下一次判断就生效
            config::reload(&conn);
            // 前面已校验过 key 存在，这里不再 unwrap：拿不到说明保存与查询不一致
            let Some(spec) = config::find(&req.key) else {
                return api_err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    1,
                    format!("配置项保存后无法读取: {}", req.key),
                );
            };
            let (v, from) = config::effective(&conn, spec);
            tracing::info!(target: "mt_server::config", key = %req.key, value = %v, from,
                apply = spec.apply.as_str(), "config: 已更新");
            Json(serde_json::json!({ "ok": true, "value": v, "from": from,
                "apply": spec.apply.as_str(),
                "apply_label": spec.apply.label_zh(),
                "restart_required": spec.apply == config::Apply::Restart }))
            .into_response()
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

pub(crate) async fn api_sources_get(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    Json(sources::load(&conn)).into_response()
}

pub(crate) async fn api_sources_put(
    State(st): State<AppState>,
    Json(req): Json<SourcesPutReq>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match sources::save(&conn, &req.sources) {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// issue #14：有 token 但用户在设置里显式关闭 Discogs 时，
    /// `/api/sources/providers` 必须如实报 enabled=false 并给出原因。
    /// 这里走真实 `build_source_registry`，避免只测手工构造的适配器。
    #[test]
    fn discogs_explicitly_disabled_is_reported_unavailable() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE preference (key TEXT PRIMARY KEY, value TEXT NOT NULL,
                                      updated_at INTEGER NOT NULL);",
        )
        .unwrap();
        discogssource::save(
            &conn,
            &discogssource::Config {
                enabled: false,
                token: "a-real-looking-token".to_string(),
            },
        )
        .unwrap();

        let reg = build_source_registry(&conn);
        let status = reg
            .provider_statuses()
            .into_iter()
            .find(|s| s.descriptor.id == "discogs")
            .unwrap();
        assert!(
            !status.enabled,
            "显式关闭的 Discogs 不能因为留有 token 就显示为可用"
        );
        assert_eq!(
            status.unavailable_reason.as_deref(),
            Some("Discogs 已在设置中关闭"),
            "关闭原因要说清楚，不能只报无 token"
        );
    }

    /// 缺省开关是关的，但没 key 的新装用户不该被说成「主动关闭」；
    /// 打开开关且有 key 时要恢复为可用。
    #[test]
    fn discogs_status_distinguishes_missing_token_from_switch_off() {
        let check = |enabled: bool, token: &str| {
            let conn = rusqlite::Connection::open_in_memory().unwrap();
            conn.execute_batch(
                "CREATE TABLE preference (key TEXT PRIMARY KEY, value TEXT NOT NULL,
                                          updated_at INTEGER NOT NULL);",
            )
            .unwrap();
            discogssource::save(
                &conn,
                &discogssource::Config {
                    enabled,
                    token: token.to_string(),
                },
            )
            .unwrap();
            build_source_registry(&conn)
                .provider_statuses()
                .into_iter()
                .find(|s| s.descriptor.id == "discogs")
                .unwrap()
        };

        let no_key = check(false, "");
        assert!(!no_key.enabled);
        assert_eq!(
            no_key.unavailable_reason.as_deref(),
            Some("未配置 Discogs token")
        );

        let on_with_key = check(true, "a-real-looking-token");
        assert!(on_with_key.enabled);
        assert_eq!(on_with_key.unavailable_reason, None);
    }
}
