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
    use tower::ServiceExt;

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

    // ------------------------------------------------------------------
    // issue #103 追加切片（纯测试，不改生产行为）：
    //   1) provider 清单的**线级** API 契约（真实路由 + 精确字段集合）；
    //   2) 三类状态在现状下的真实表现（characterization，钉住现状）；
    //   3)「关闭后零请求」跑在**真实生产门闩**上（可观测的请求计数）。
    // ------------------------------------------------------------------

    /// 造一个只含 `preference` 表的内存库 + AppState。
    /// provider 清单与统一判定只读 `preference`（sources JSON 与 Discogs
    /// 配置都存在这张表里），不需要完整 schema。
    fn mem_state(setup: impl FnOnce(&rusqlite::Connection)) -> AppState {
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

    /// 走真实 handler 取 provider 清单。
    async fn providers_items(st: &AppState) -> serde_json::Value {
        let res = api_source_providers(State(st.clone())).await;
        let body = to_bytes(res.into_body(), 1_000_000).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(body.as_ref()).unwrap();
        assert_eq!(json["ok"], true);
        json["items"].clone()
    }

    /// 走**真实路由**（GET /api/sources/providers）取 provider 清单：线级契约。
    async fn providers_items_over_http(st: &AppState) -> serde_json::Value {
        let app = crate::routes::build(st.clone());
        let res = app
            .oneshot(
                axum::http::Request::get("/api/sources/providers")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), axum::http::StatusCode::OK);
        let body = to_bytes(res.into_body(), 1_000_000).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(body.as_ref()).unwrap();
        assert_eq!(json["ok"], true);
        json["items"].clone()
    }

    /// 从清单里取某个 provider 条目。
    fn item<'a>(items: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
        items
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["id"] == id)
            .unwrap_or_else(|| panic!("provider 清单里必须有 {id}"))
    }

    /// issue #103 追加：API 契约测试——走真实路由（GET /api/sources/providers），
    /// 钉住响应体的完整形状：`ok`、items 的条数与顺序、每个 provider 的字段集合。
    ///
    /// 字段集合用**精确相等**而不是「包含」：以后若要把三态显式化（给 provider
    /// 加一个状态字段），这条断言会立刻显形，而不是悄悄多出一个没人审过的字段。
    #[tokio::test]
    async fn providers_route_wire_contract_pins_shape_order_and_descriptor_mapping() {
        let st = mem_state(|_| {});
        let items = providers_items_over_http(&st).await;
        let arr = items.as_array().unwrap();
        assert_eq!(arr.len(), 3, "清单必须列出注册表里的三个源");
        let ids: Vec<&str> = arr.iter().map(|v| v["id"].as_str().unwrap()).collect();
        assert_eq!(
            ids,
            vec!["musicbrainz", "itunes", "discogs"],
            "清单顺序必须与注册顺序一致"
        );
        for v in arr {
            let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(|k| k.as_str()).collect();
            keys.sort_unstable();
            assert_eq!(
                keys,
                vec![
                    "enabled",
                    "homepage",
                    "id",
                    "kind",
                    "name",
                    "rate_per_sec",
                    "requires_key",
                    "unavailable_reason",
                ],
                "provider 条目的字段集合被改动：{v}"
            );
        }
        // 描述符 → 条目的映射不能串（MB / Discogs 接错源是历史踩过的坑，issue #34）。
        let mb = item(&items, "musicbrainz");
        assert_eq!(mb["name"], "MusicBrainz");
        assert_eq!(mb["kind"], "Metadata");
        assert_eq!(mb["requires_key"], false);
        assert_eq!(mb["rate_per_sec"], 1.0);
        assert_eq!(mb["homepage"], "https://musicbrainz.org");
        assert_eq!(mb["enabled"], true);
        assert!(mb["unavailable_reason"].is_null());
        let it = item(&items, "itunes");
        assert_eq!(it["name"], "iTunes Search API");
        assert_eq!(it["kind"], "Metadata");
        assert_eq!(it["requires_key"], false);
        assert_eq!(it["rate_per_sec"], 0.4);
        assert_eq!(it["homepage"], "https://performance-partners.apple.com");
        assert_eq!(it["enabled"], true);
        assert!(it["unavailable_reason"].is_null());
        let dg = item(&items, "discogs");
        assert_eq!(dg["name"], "Discogs");
        assert_eq!(dg["kind"], "Metadata");
        assert_eq!(dg["requires_key"], true);
        assert_eq!(dg["rate_per_sec"], 0.9);
        assert_eq!(dg["homepage"], "https://www.discogs.com");
        // 没有 token 的 Discogs 必须在清单里报不可用（issue #14）。
        assert_eq!(dg["enabled"], false);
        assert_eq!(dg["unavailable_reason"], "未配置 Discogs token");
    }

    /// issue #103 追加（现状钉住，**不是**期望行为）：
    /// provider 清单**分不开**「未配置 key」与「默认关闭」——两者都是
    /// `enabled=false` + `"未配置 Discogs token"`，条目逐字段相同。
    /// 两者只有在**叠加**统一判定 `config::source_enabled` 时才分得开
    /// （Some(true) vs Some(false)）。
    ///
    /// 缺口位置（修复需改这里，属产品口径）：
    /// - `crates/mt-server/src/discogssource.rs:95-98`：`resolve()` 把
    ///   「开关行从未写过」（`db_enabled == None`）折成 `false`，
    ///   「从未配置过」在这一步就丢了；
    /// - `crates/mt-sources/src/provider.rs:268-278`：`unavailable_reason()`
    ///   只有「没 token」/「开关关了」两支，给不出第三种形态；
    /// - `crates/mt-server/src/routes/config.rs:52-61`：`SourceProviderView`
    ///   没有承载状态的字段。
    /// 要让清单本身三分，得加新状态字段 / 把开关改成三态，属**新生产行为**，
    /// 不在本切片内 —— 需人工裁决。
    #[tokio::test]
    async fn providers_route_cannot_separate_missing_key_from_default_off_today() {
        // 未配置 key：开关开着但没填 token。
        let missing_key = mem_state(|c| {
            discogssource::save(
                c,
                &discogssource::Config {
                    enabled: true,
                    token: String::new(),
                },
            )
            .unwrap();
        });
        // 默认关闭：从来没配过 Discogs（没有任何 preference 行）。
        let default_off = mem_state(|_| {});

        let mk = item(&providers_items(&missing_key).await, "discogs").clone();
        let df = item(&providers_items(&default_off).await, "discogs").clone();

        // 现状：清单里两者完全同形。
        assert_eq!(mk["enabled"], false);
        assert_eq!(df["enabled"], false);
        assert_eq!(mk["unavailable_reason"], "未配置 Discogs token");
        assert_eq!(df["unavailable_reason"], "未配置 Discogs token");
        assert_eq!(
            mk, df,
            "现状：两类状态在 provider 清单里无法区分（钉住现状，非期望行为）"
        );

        // 唯一能分开它们的是统一判定——它不在清单里，界面拿不到。
        {
            let conn = missing_key.db.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(config::source_enabled(&conn, "discogs"), Some(true));
        }
        {
            let conn = default_off.db.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(config::source_enabled(&conn, "discogs"), Some(false));
        }
    }

    /// issue #103 追加（现状钉住，**不是**期望行为）：
    /// 「显式关闭」与「默认关闭」在 provider 清单里**完全同形**
    /// （`enabled=false` + `"Discogs 已在设置中关闭"`），统一判定也分不开
    /// （两边都是 Some(false)）。
    ///
    /// 根因：开关在 `crates/mt-server/src/discogssource.rs:43` 的
    /// `Config.enabled` 里是 **bool**，「从来没配过」与「配了但存的是 0」
    /// 在 `resolve()`（同文件 `:95-98`）第一次降维时就丢了；
    /// 于是清单那句「已在设置中关闭」在「默认关闭」时其实在说谎
    /// （用户根本没在设置里动过它）。
    /// 该状态在生产可达：只设 `MT_DISCOGS_KEY` 环境变量、不设
    /// `MT_DISCOGS_ENABLED` 时，落到的正是这一档。
    ///
    /// 缺口：要把开关改成三态（`Option<bool>` / 枚举）才能区分，
    /// 属**生产行为变更 / 产品口径**，不在本切片内。
    #[tokio::test]
    async fn providers_route_cannot_separate_explicit_off_from_default_off_today() {
        // 显式关闭：用户在设置里存了 token 且把开关关掉。
        let explicit_off = mem_state(|c| {
            discogssource::save(
                c,
                &discogssource::Config {
                    enabled: false,
                    token: "tok-explicit-off".to_string(),
                },
            )
            .unwrap();
        });
        // 默认关闭（有 token）：只写了 token，开关行从未写过 = 用户没动过开关。
        let default_off = mem_state(|c| {
            c.execute(
                "INSERT INTO preference (key, value, updated_at) VALUES (?1, ?2, 0)",
                rusqlite::params![discogssource::KEY_TOKEN, "tok-default-off"],
            )
            .unwrap();
        });

        let eo = item(&providers_items(&explicit_off).await, "discogs").clone();
        let df = item(&providers_items(&default_off).await, "discogs").clone();

        assert_eq!(eo["enabled"], false);
        assert_eq!(df["enabled"], false);
        assert_eq!(eo["unavailable_reason"], "Discogs 已在设置中关闭");
        assert_eq!(df["unavailable_reason"], "Discogs 已在设置中关闭");
        assert_eq!(
            eo, df,
            "现状：显式关闭与默认关闭在 provider 清单里完全同形（钉住现状，非期望行为）"
        );

        // 统一判定同样分不开：两边都是 Some(false)。
        {
            let conn = explicit_off.db.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(config::source_enabled(&conn, "discogs"), Some(false));
        }
        {
            let conn = default_off.db.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(config::source_enabled(&conn, "discogs"), Some(false));
        }
    }

    /// issue #103 追加（现状钉住，**不是**期望行为）：
    /// 「默认关闭」**本身就不是一种形态**——它取决于库里有没有 token 行：
    /// - 从没配过（无任何 preference 行）→ 清单报 `未配置 Discogs token`；
    /// - 只配了 token、开关行从未写过 → 清单报 `Discogs 已在设置中关闭`。
    ///
    /// 于是 provider 清单在现状下只有**两种**不可用形态
    /// （`未配置 Discogs token` / `Discogs 已在设置中关闭`），
    /// 而 issue #103 要求的三类状态需要第三种形态 —— 现状给不出：
    /// - 「未配置 key」与「默认关闭（无行）」共用第一种；
    /// - 「显式关闭」与「默认关闭（只有 token）」共用第二种。
    ///
    /// 第二行的文案还会**说谎**：用户从没动过开关，界面却说「已在设置中关闭」。
    /// 该状态在生产可达：只设 `MT_DISCOGS_KEY`、不设 `MT_DISCOGS_ENABLED` 时，
    /// `resolve()` 走到 `db_enabled == None` 分支，落到的正是这一档。
    ///
    /// 缺口位置见上一个用例的文档注释；修复属生产行为变更 / 产品口径，需人工裁决。
    #[tokio::test]
    async fn providers_route_default_off_itself_has_two_shapes_depending_on_token() {
        // 默认关闭 · 从没配过（库里没有任何 Discogs 行）。
        let never = mem_state(|_| {});
        // 默认关闭 · 只写了 token，开关行从未写过（用户没动过开关）。
        let token_only = mem_state(|c| {
            c.execute(
                "INSERT INTO preference (key, value, updated_at) VALUES (?1, ?2, 0)",
                rusqlite::params![discogssource::KEY_TOKEN, "tok-token-only"],
            )
            .unwrap();
        });
        // 显式关闭：用户在设置里存了 token 且把开关关掉。
        let explicit_off = mem_state(|c| {
            discogssource::save(
                c,
                &discogssource::Config {
                    enabled: false,
                    token: "tok-explicit-off".to_string(),
                },
            )
            .unwrap();
        });

        let never_v = item(&providers_items(&never).await, "discogs").clone();
        let token_only_v = item(&providers_items(&token_only).await, "discogs").clone();
        let explicit_v = item(&providers_items(&explicit_off).await, "discogs").clone();

        // 三者都不可用。
        assert_eq!(never_v["enabled"], false);
        assert_eq!(token_only_v["enabled"], false);
        assert_eq!(explicit_v["enabled"], false);

        // 「默认关闭」自身就是两种形态 —— 清单只有两种不可用文案。
        assert_eq!(never_v["unavailable_reason"], "未配置 Discogs token");
        assert_eq!(token_only_v["unavailable_reason"], "Discogs 已在设置中关闭");

        // 「只写了 token」与「显式关闭」在清单里完全同形（缺口）。
        assert_eq!(
            token_only_v, explicit_v,
            "现状：只配了 token 与显式关闭在清单里完全同形（钉住现状，非期望行为）"
        );

        // 统一判定也分不开这三档：全是 Some(false)。
        for st in [&never, &token_only, &explicit_off] {
            let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(
                config::source_enabled(&conn, "discogs"),
                Some(false),
                "三档「关闭」在统一判定上都是 Some(false)，没有任何一档是第三种状态"
            );
        }

        // 现清单唯一能区分的一对：无 token  vs  有 token 且开关关掉
        // （文案不同）。issue #103 要的「三类」需要第三段文案，现状没有。
        assert_ne!(
            never_v["unavailable_reason"], explicit_v["unavailable_reason"],
            "现状清单只在「无 token / 开关关掉」这一对上可分"
        );
    }

    /// issue #103 追加（现状钉住 + 真实零请求证据）：
    ///
    /// 1) **现状（清单侧）**：MusicBrainz 的开关在 `/api/sources` 里，但 provider 清单
    ///    没有把它接进去——`build_source_registry`（`crates/mt-server/src/routes/config.rs:28-30`）
    ///    注册 MB 时只注入了 HTTP 工厂，没有注入启用状态；而 `MusicBrainzSource`
    ///    （`crates/mt-sources/src/provider.rs:138-142`）本身也没有 enabled 字段，
    ///    于是走 trait 默认的 `enabled() == true`。
    ///    结果：用户在 `/api/sources` 关掉 MB 之后，清单仍报 `enabled=true`、无原因，
    ///    与统一判定 `source_enabled("musicbrainz") == Some(false)` 矛盾。
    ///    这里钉住**现状**（不是期望行为）；缺口写进报告等人工裁决。
    ///    （Discogs 是反例：`routes/config.rs:45` 显式 `.with_enabled(dg_cfg.enabled)`，
    ///    所以只有它接上了开关。）
    ///
    /// 2) **真实零请求证据（请求侧）**：关掉 MB 后，专辑级发行查询
    ///    （`albumsource::lookup_with`——真实生产门闩，`crates/mt-server/src/albumsource.rs:153`
    ///    的 `source_enabled(conn, "musicbrainz")` 判定）一次都不出网：
    ///    注入的计数 fake 源调用次数 == 0；对照组（MB 开启）== 1，
    ///    证明这个 0 不是「seam 根本不会出网」的真空断言。
    ///
    ///    观测方式：注入的 `search` 闭包自带 `AtomicUsize` 计数器（仓内既有做法，
    ///    `crates/mt-server/src/albumsource.rs:346` 的既有用例同一手法），
    ///    **不是**「没报错」当证据。
    #[tokio::test]
    async fn providers_list_ignores_musicbrainz_switch_while_request_gate_holds_zero_requests() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        // MB 关闭（/api/sources 里的开关）
        let off = mem_state(|c| {
            let mut list = crate::sources::defaults();
            list[0].enabled = false; // MusicBrainz
            crate::sources::save(c, &list).unwrap();
        });
        let items = providers_items_over_http(&off).await;
        let mb = item(&items, "musicbrainz");

        // 现状钉住：清单不反映 /api/sources 的开关。
        assert_eq!(mb["enabled"], true, "现状：清单未接入 MB 开关");
        assert!(
            mb["unavailable_reason"].is_null(),
            "现状：清单未给出不可用原因"
        );
        {
            let conn = off.db.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(
                config::source_enabled(&conn, "musicbrainz"),
                Some(false),
                "统一判定必须已经是关闭（真实请求门闩读的就是这一份）"
            );
        }

        // 真实生产门闩：关闭后零请求。
        let calls = Arc::new(AtomicUsize::new(0));
        {
            let conn = off.db.lock().unwrap_or_else(|e| e.into_inner());
            let got =
                crate::albumsource::lookup_with(&conn, "关闭探针专辑", Some("Beyond"), |q| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(q.title, "关闭探针专辑");
                    Ok(vec![mt_sources::Candidate {
                        source: Some("musicbrainz".into()),
                        release_id: "rel-off-probe".into(),
                        title: "关闭探针专辑".into(),
                        artist: Some("Beyond".into()),
                        year: Some(2003),
                        track_count: Some(1),
                        extra: Default::default(),
                    }])
                })
                .unwrap();
            // 主结论先断言：关闭后 fake 源零请求（计数是这条 AC 的直接证据）。
            assert_eq!(
                calls.load(Ordering::SeqCst),
                0,
                "MB 关闭后 fake 源零请求（真实生产门闩 albumsource::lookup_with）"
            );
            assert!(got.is_none(), "MB 关闭后不得给出专辑级候选：{got:?}");
        }

        // 对照组：MB 开启时同一 seam 必须真的出网 1 次。
        let on = mem_state(|_| {});
        let on_calls = Arc::new(AtomicUsize::new(0));
        {
            let conn = on.db.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(config::source_enabled(&conn, "musicbrainz"), Some(true));
            let got = crate::albumsource::lookup_with(&conn, "乐与怒", Some("Beyond"), |q| {
                on_calls.fetch_add(1, Ordering::SeqCst);
                assert_eq!(q.title, "乐与怒");
                Ok(vec![mt_sources::Candidate {
                    source: Some("musicbrainz".into()),
                    release_id: "rel-on-probe".into(),
                    title: "乐与怒".into(),
                    artist: Some("Beyond".into()),
                    year: Some(1993),
                    track_count: Some(13),
                    extra: Default::default(),
                }])
            })
            .unwrap();
            assert!(got.is_some(), "MB 开启时必须拿到候选：{got:?}");
        }
        assert_eq!(
            on_calls.load(Ordering::SeqCst),
            1,
            "对照组：MB 开启后 fake 源必须出网 1 次，证明上面的 0 不是真空断言"
        );
    }
}
