//! 配置 / 数据源 / 代理的 HTTP handlers。
//!
//! 从 lib.rs 原样搬迁（T97）：函数体逐字未动，只把 handler 改为
//! `pub(crate)` 供 router 引用；`api_err` 等私有项对后代模块天然可见，
//! 无需任何可见性放宽。

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use serde::{Deserialize, Serialize};

use crate::{AppState, api_err, config, discogssource, recognize_mode, sources};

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
    reg.register(Box::new(
        MusicBrainzSource::with_factory(|| Box::new(crate::config::client_musicbrainz()))
            // issue #338：MB 的开关在 `/api/sources` 里，清单必须接进去——
            // 用户关掉 MB 之后清单还报 enabled=true 是在替用户说谎。
            .with_enabled(config::source_enabled(conn, "musicbrainz").unwrap_or(true)),
    ));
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
            // issue #338：开关按三态进（用户从没动过 ≠ 用户显式关掉）。
            .with_switch(discogssource::switch_state(conn)),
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
    /// 四态状态（#338）：`unconfigured` / `disabled` / `default_off` / `enabled`。
    /// 前端按它分档，不要去解析 `unavailable_reason` 的文案。
    state: mt_sources::provider::SourceState,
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
            state: s.state,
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
    // 按配置项的 kind 校验值：以前只有 `recognize.mode` 有白名单，
    // `watch.interval_sec=abc` 也能 200 落库，消费方只能静默回落默认值，
    // 而界面一直显示 `abc`（NAS 全量只读测试 D5）。空值仍表示「清除」。
    if let Some(raw) = req
        .value
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        && let Some(spec) = config::find(&req.key)
    {
        match spec.kind {
            config::Kind::Int => {
                let Ok(n) = raw.parse::<i64>() else {
                    return api_err(
                        StatusCode::BAD_REQUEST,
                        2,
                        format!("配置项 {} 需要整数，收到: {raw}", req.key),
                    );
                };
                if let Some((lo, hi)) = config::int_bounds(&req.key)
                    && !(lo..=hi).contains(&n)
                {
                    return api_err(
                        StatusCode::BAD_REQUEST,
                        2,
                        format!("配置项 {} 需在 {lo}–{hi} 之间，收到: {n}", req.key),
                    );
                }
            }
            config::Kind::Bool => {
                if !matches!(raw, "0" | "1" | "true" | "false") {
                    return api_err(
                        StatusCode::BAD_REQUEST,
                        2,
                        format!("配置项 {} 需要 0/1，收到: {raw}", req.key),
                    );
                }
            }
            config::Kind::Text => {}
        }
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    // 识别模式（#15 AC1 / AC3）：只认 legacy / shadow / v2，
    // 且 `v2` 必须先过评估门禁（#810：引擎侧的恒真门已撤销）。
    if req.key == "recognize.mode"
        && let Some(v) = req.value.as_deref()
    {
        if !recognize_mode::is_valid(v) {
            return api_err(
                StatusCode::BAD_REQUEST,
                3,
                format!(
                    "未知识别模式: {v}（可选 {}）",
                    recognize_mode::MODES.join(" / ")
                ),
            );
        }
        if v == recognize_mode::V2
            && let Some(reason) = recognize_mode::v2_block_reason(&conn, &st.data_dir)
        {
            return api_err(StatusCode::BAD_REQUEST, 4, reason);
        }
    }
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
    // 只接受已知源，且不允许重复 id / 越界 trust：整表覆盖语义下，一个
    // 拼错的 id 就能把真实源全挤掉（D6）。校验放在写库前，失败不改任何状态。
    let mut seen = std::collections::HashSet::new();
    for s in &req.sources {
        if !sources::known_ids().contains(&s.id.as_str()) {
            return api_err(
                StatusCode::BAD_REQUEST,
                2,
                format!(
                    "未知数据源: {}（可选 {}）",
                    s.id,
                    sources::known_ids().join(" / ")
                ),
            );
        }
        if !seen.insert(s.id.clone()) {
            return api_err(StatusCode::BAD_REQUEST, 2, format!("数据源重复: {}", s.id));
        }
        if !(0.0..=1.0).contains(&s.trust) || !s.trust.is_finite() {
            return api_err(
                StatusCode::BAD_REQUEST,
                2,
                format!("数据源 {} 的 trust 需在 0–1 之间", s.id),
            );
        }
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match sources::save(&conn, &req.sources) {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[cfg(test)]
#[path = "config_tests.rs"]
mod tests;
