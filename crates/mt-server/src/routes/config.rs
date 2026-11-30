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
        Box::new(crate::config::client_musicbrainz())
    })));
    reg.register(Box::new(ITunesSource::with_factory(|| {
        Box::new(crate::config::client_itunes())
    })));
    let dg_cfg = discogssource::load(conn);
    let dg_token = if dg_cfg.token.trim().is_empty() {
        None
    } else {
        Some(dg_cfg.token)
    };
    reg.register(Box::new(
        DiscogsSource::with_factory(|| Box::new(crate::config::client_discogs()))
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
    use axum::body::to_bytes;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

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

    /// issue #103：`/api/sources/providers` 必须区分「未配置 key / 显式关闭 / 默认关闭」，
    /// 且 enabled / unavailable_reason 要与统一判定 `config::source_enabled` 一致。
    /// 直接调用真实 handler 而非手工构造适配器：route 若写死 `enabled: true` 会在此变红。
    #[tokio::test]
    async fn providers_route_distinguishes_three_states_and_matches_unified_judgment() {
        fn state_with(setup: impl FnOnce(&rusqlite::Connection)) -> AppState {
            let conn = rusqlite::Connection::open_in_memory().unwrap();
            conn.execute_batch(
                "CREATE TABLE preference (key TEXT PRIMARY KEY, value TEXT NOT NULL,
                                          updated_at INTEGER NOT NULL);",
            )
            .unwrap();
            setup(&conn);
            let db = Arc::new(Mutex::new(conn));
            AppState {
                data_dir: PathBuf::from("."),
                db_path: PathBuf::from(":memory:"),
                music_dir: None,
                read_only: true,
                db: db.clone(),
                auth: Arc::new(crate::auth::Auth::new(None, None, true)),
                jobs: crate::jobs::JobHub::new(db),
                cancel: Arc::new(Mutex::new(std::collections::HashMap::new())),
            }
        }

        async fn discogs_view(st: &AppState) -> serde_json::Value {
            let res = api_source_providers(State(st.clone())).await;
            let body = to_bytes(res.into_body(), 1_000_000).await.unwrap();
            let json: serde_json::Value = serde_json::from_slice(body.as_ref()).unwrap();
            assert_eq!(json["ok"], true);
            json["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|v| v["id"] == "discogs")
                .cloned()
                .unwrap()
        }

        fn unified(st: &AppState) -> Option<bool> {
            let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
            config::source_enabled(&conn, "discogs")
        }

        // 三类真实配置：显式打开但没 key / 有 key 但显式关闭 / 从没配置过（默认关闭）
        let missing_key = state_with(|c| {
            discogssource::save(
                c,
                &discogssource::Config {
                    enabled: true,
                    token: String::new(),
                },
            )
            .unwrap();
        });
        let explicit_off = state_with(|c| {
            discogssource::save(
                c,
                &discogssource::Config {
                    enabled: false,
                    token: "a-real-looking-token".to_string(),
                },
            )
            .unwrap();
        });
        let default_off = state_with(|_| {});

        let mk = discogs_view(&missing_key).await;
        let eo = discogs_view(&explicit_off).await;
        let df = discogs_view(&default_off).await;

        // 精确锁定 route 映射：写死 enabled=true 或丢原因都会失败
        assert_eq!(mk["enabled"], false);
        assert_eq!(mk["unavailable_reason"], "未配置 Discogs token");
        assert_eq!(eo["enabled"], false);
        assert_eq!(eo["unavailable_reason"], "Discogs 已在设置中关闭");
        assert_eq!(df["enabled"], false);
        assert_eq!(df["unavailable_reason"], "未配置 Discogs token");

        // 与统一判定一致：默认关 / 显式关为 false；显式开但缺 key 为 true
        // （统一判定反映用户开关，清单 enabled 还叠加了「有没有 key」）
        assert_eq!(unified(&missing_key), Some(true));
        assert_eq!(unified(&explicit_off), Some(false));
        assert_eq!(unified(&default_off), Some(false));

        // 三态在 (统一判定, 清单 enabled, 原因) 组合上两两可区分
        let triples = [
            (
                unified(&missing_key),
                mk["enabled"].as_bool(),
                mk["unavailable_reason"].as_str(),
            ),
            (
                unified(&explicit_off),
                eo["enabled"].as_bool(),
                eo["unavailable_reason"].as_str(),
            ),
            (
                unified(&default_off),
                df["enabled"].as_bool(),
                df["unavailable_reason"].as_str(),
            ),
        ];
        for i in 0..triples.len() {
            for j in (i + 1)..triples.len() {
                assert_ne!(triples[i], triples[j], "三态必须在清单+统一判定上可区分");
            }
        }

        // 残留差异（#103 不新增生产行为）：当前实现把「未配置 key」和「默认关闭」
        // 显示成同一句 "未配置 Discogs token"，两者只能靠统一判定 Some(true)/Some(false)
        // 区分；要让界面文案也三分需给 route/适配器加新状态字段，属于新生产行为。
    }
}
