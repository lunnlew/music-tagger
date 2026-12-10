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

        // #338：清单与统一判定现在能分清三档（旧实现把「未配置 key」与
        // 「默认关闭」显示成同一句 "未配置 Discogs token"，只能靠统一判定区分）。
    }

    // ------------------------------------------------------------------
    // issue #103 追加切片（PR #336 的 characterization → #338 落地后的断言）：
    //   1) provider 清单的**线级** API 契约（真实路由 + 精确字段集合）；
    //   2) 三类状态在清单里的真实表现（#338 后已可区分）；
    //   3)「关闭后零请求」跑在**真实生产门闩**上（可观测的请求计数）。
    // ------------------------------------------------------------------

    /// 造一个只含 `preference` 表的内存库 + AppState（全模块共用）。
    /// provider 清单与统一判定只读 `preference`（sources JSON 与 Discogs
    /// 配置都存在这张表里），不需要完整 schema。
    fn state_with(setup: impl FnOnce(&rusqlite::Connection)) -> AppState {
        // 数据目录每个用例一个独立临时目录：`v2` 门禁读
        // `<data_dir>/eval/replay-gate.json`（#833 裁决 A），用 `"."` 会让用例
        // 读到工作树里恰好存在的文件 —— 结果取决于从哪个目录跑测试。
        static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let data_dir =
            std::env::temp_dir().join(format!("mt-config-test-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data_dir);
        std::fs::create_dir_all(&data_dir).unwrap();
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE preference (key TEXT PRIMARY KEY, value TEXT NOT NULL,
                                      updated_at INTEGER NOT NULL);",
        )
        .unwrap();
        setup(&conn);
        let db = Arc::new(Mutex::new(conn));
        AppState {
            data_dir,
            db_path: PathBuf::from(":memory:"),
            music_dir: None,
            read_only: true,
            db: db.clone(),
            auth: Arc::new(crate::auth::Auth::new(None, None, true)),
            jobs: crate::jobs::JobHub::new(db),
            cancel: Arc::new(Mutex::new(std::collections::HashMap::new())),
        }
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
        let st = state_with(|_| {});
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
                    "state",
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
        assert_eq!(mb["state"], "enabled");
        assert!(mb["unavailable_reason"].is_null());
        let it = item(&items, "itunes");
        assert_eq!(it["name"], "iTunes Search API");
        assert_eq!(it["kind"], "Metadata");
        assert_eq!(it["requires_key"], false);
        assert_eq!(it["rate_per_sec"], 0.4);
        assert_eq!(it["homepage"], "https://performance-partners.apple.com");
        assert_eq!(it["enabled"], true);
        assert_eq!(it["state"], "enabled");
        assert!(it["unavailable_reason"].is_null());
        let dg = item(&items, "discogs");
        assert_eq!(dg["name"], "Discogs");
        assert_eq!(dg["kind"], "Metadata");
        assert_eq!(dg["requires_key"], true);
        assert_eq!(dg["rate_per_sec"], 0.9);
        assert_eq!(dg["homepage"], "https://www.discogs.com");
        // 没有 token 的 Discogs 必须在清单里报不可用（issue #14）。
        assert_eq!(dg["enabled"], false);
        assert_eq!(dg["state"], "unconfigured");
        assert_eq!(dg["unavailable_reason"], "未配置 Discogs token");
    }

    /// issue #338（选项 A；2026-12-02 owner 裁决「按照A执行」）：
    /// provider 清单必须把**四档状态**两两区分开：
    /// - `unconfigured`：缺凭据（没 token）——「从没配过 Discogs」与
    ///   「开关开着但没填 token」都归这一档，因为两者卡在同一件事上：先弄到 token；
    /// - `disabled`：有 token 且用户**显式**关掉了；
    /// - `default_off`：有 token 但用户**从没动过**开关（停在默认位置）；
    /// - `enabled`：有 token 且开关打开。
    ///
    /// 旧清单只有 `enabled: bool` + 一句 `unavailable_reason`，
    /// 于是「显式关闭」与「从没动过」同形（都报「已在设置中关闭」），
    /// 而后者其实在替用户编造他没做过的操作。
    #[tokio::test]
    async fn providers_route_distinguishes_all_four_source_states() {
        // 缺 token：开关开着（用户想用，只是还没填 token）。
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
        // 显式关闭：存了 token 并把开关关掉。
        let explicit_off = state_with(|c| {
            discogssource::save(
                c,
                &discogssource::Config {
                    enabled: false,
                    token: "tok-explicit-off".to_string(),
                },
            )
            .unwrap();
        });
        // 从没动过开关：只写了 token，开关行从未写过（用户没动过它）。
        let never_touched = state_with(|c| {
            c.execute(
                "INSERT INTO preference (key, value, updated_at) VALUES (?1, ?2, 0)",
                rusqlite::params![discogssource::KEY_TOKEN, "tok-never-touched"],
            )
            .unwrap();
        });
        // 正常可用：存了 token 并打开开关。
        let enabled = state_with(|c| {
            discogssource::save(
                c,
                &discogssource::Config {
                    enabled: true,
                    token: "tok-enabled".to_string(),
                },
            )
            .unwrap();
        });

        async fn view(st: &AppState) -> serde_json::Value {
            item(&providers_items_over_http(st).await, "discogs").clone()
        }
        let mk = view(&missing_key).await;
        let eo = view(&explicit_off).await;
        let nt = view(&never_touched).await;
        let en = view(&enabled).await;

        assert_eq!(mk["state"], "unconfigured");
        assert_eq!(mk["enabled"], false);
        assert_eq!(mk["unavailable_reason"], "未配置 Discogs token");

        assert_eq!(eo["state"], "disabled");
        assert_eq!(eo["enabled"], false);
        assert_eq!(eo["unavailable_reason"], "Discogs 已在设置中关闭");

        assert_eq!(nt["state"], "default_off");
        assert_eq!(nt["enabled"], false);
        assert_eq!(
            nt["unavailable_reason"], "Discogs 默认关闭（可在设置中开启）",
            "用户从没动过开关，不能说成「已在设置中关闭」"
        );

        assert_eq!(en["state"], "enabled");
        assert_eq!(en["enabled"], true);
        assert!(en["unavailable_reason"].is_null());

        // 四档在 (state, enabled, reason) 上两两不同：任何一档都不能与另一档同形。
        let quads = [
            (
                mk["state"].as_str(),
                mk["enabled"].as_bool(),
                mk["unavailable_reason"].as_str(),
            ),
            (
                eo["state"].as_str(),
                eo["enabled"].as_bool(),
                eo["unavailable_reason"].as_str(),
            ),
            (
                nt["state"].as_str(),
                nt["enabled"].as_bool(),
                nt["unavailable_reason"].as_str(),
            ),
            (
                en["state"].as_str(),
                en["enabled"].as_bool(),
                en["unavailable_reason"].as_str(),
            ),
        ];
        for i in 0..quads.len() {
            for j in (i + 1)..quads.len() {
                assert_ne!(quads[i], quads[j], "四档状态必须两两可区分");
            }
        }

        // 清单的可用性与统一判定 `config::source_enabled` 不得分叉：
        // 清单 enabled 额外叠加了「有没有凭据」，开关本身以统一判定为准。
        for (st, expected_switch) in [
            (&missing_key, Some(true)),
            (&explicit_off, Some(false)),
            (&never_touched, Some(false)),
            (&enabled, Some(true)),
        ] {
            let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(
                config::source_enabled(&conn, "discogs"),
                expected_switch,
                "统一判定的开关值不得与清单分叉"
            );
        }
    }

    /// issue #338：清单的状态必须与**运行时请求门闩**同源——
    /// 用户关掉 Discogs 后运行时零请求，清单也必须报不可用；
    /// 用户打开后运行时会出网，清单必须报可用。
    /// 旧清单把「从没动过」说成「已关闭」，这一条以前不成立。
    #[tokio::test]
    async fn providers_route_agrees_with_runtime_gate_on_discogs_switch() {
        async fn view(st: &AppState) -> serde_json::Value {
            item(&providers_items_over_http(st).await, "discogs").clone()
        }
        // 显式关闭
        let off = state_with(|c| {
            discogssource::save(
                c,
                &discogssource::Config {
                    enabled: false,
                    token: "tok-off".to_string(),
                },
            )
            .unwrap();
        });
        // 打开
        let on = state_with(|c| {
            discogssource::save(
                c,
                &discogssource::Config {
                    enabled: true,
                    token: "tok-on".to_string(),
                },
            )
            .unwrap();
        });

        let off_v = view(&off).await;
        let on_v = view(&on).await;
        assert_eq!(off_v["enabled"], false);
        assert_eq!(off_v["state"], "disabled");
        assert_eq!(on_v["enabled"], true);
        assert_eq!(on_v["state"], "enabled");

        // 运行时门闩（`discogssource::load().enabled`，`lookup()` 真正读的那一份）
        // 必须与清单的可用性同向。
        {
            let conn = off.db.lock().unwrap_or_else(|e| e.into_inner());
            assert!(
                !discogssource::load(&conn).enabled,
                "运行时必须同样判为关闭（否则清单说关、实际照出网）"
            );
            assert_eq!(discogssource::switch_state(&conn), Some(false));
        }
        {
            let conn = on.db.lock().unwrap_or_else(|e| e.into_inner());
            assert!(discogssource::load(&conn).enabled, "运行时必须同样判为开启");
            assert_eq!(discogssource::switch_state(&conn), Some(true));
        }
    }

    /// issue #338：全新装（Discogs 一行都没写过）→ 清单报 `unconfigured` +
    /// 「未配置 Discogs token」——这是新装用户真正要解决的那件事，
    /// 不能被说成「已关闭」（用户没关过任何东西）。
    ///
    /// 「从没配过」与「开关开着但没填 token」同归 `unconfigured` 是**有意的**：
    /// 两者卡在同一件事上（先弄到 token），枚举里也只有这一档缺凭据。
    #[tokio::test]
    async fn providers_route_reports_unconfigured_for_never_configured_discogs() {
        let never = state_with(|_| {});
        let items = providers_items_over_http(&never).await;
        let dg = item(&items, "discogs");
        assert_eq!(dg["state"], "unconfigured");
        assert_eq!(dg["enabled"], false);
        assert_eq!(dg["unavailable_reason"], "未配置 Discogs token");
    }

    /// issue #338：`/api/discogs/config` 必须把四档状态如实报给设置页，
    /// 否则前端只能自己猜（于是把「从没动过开关」说成「已在设置中关闭」）。
    #[tokio::test]
    async fn discogs_config_route_reports_four_states() {
        async fn state_of(st: &AppState) -> String {
            let app = crate::routes::build(st.clone());
            let res = app
                .oneshot(
                    axum::http::Request::get("/api/discogs/config")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), axum::http::StatusCode::OK);
            let body = to_bytes(res.into_body(), 1_000_000).await.unwrap();
            let json: serde_json::Value = serde_json::from_slice(body.as_ref()).unwrap();
            json["state"].as_str().unwrap_or_default().to_string()
        }

        // 从没配过：缺凭据。
        let never = state_with(|_| {});
        // 只写了 token、开关行从未写过：用户从没动过开关。
        let never_touched = state_with(|c| {
            c.execute(
                "INSERT INTO preference (key, value, updated_at) VALUES (?1, ?2, 0)",
                rusqlite::params![discogssource::KEY_TOKEN, "tok-never-touched"],
            )
            .unwrap();
        });
        // 用户显式关掉。
        let explicit_off = state_with(|c| {
            discogssource::save(
                c,
                &discogssource::Config {
                    enabled: false,
                    token: "tok-off".to_string(),
                },
            )
            .unwrap();
        });
        // 用户打开。
        let on = state_with(|c| {
            discogssource::save(
                c,
                &discogssource::Config {
                    enabled: true,
                    token: "tok-on".to_string(),
                },
            )
            .unwrap();
        });

        assert_eq!(state_of(&never).await, "unconfigured");
        assert_eq!(state_of(&never_touched).await, "default_off");
        assert_eq!(state_of(&explicit_off).await, "disabled");
        assert_eq!(state_of(&on).await, "enabled");
    }

    /// issue #338 残余 2：勾选框（`enabled`）与提示（`state`）**不得自相矛盾**。
    ///
    /// 勾选框显示的是开关，提示说的是「能不能用」：
    /// - 开关关 → 两边都说关（`enabled=false`，state ∈ {disabled, default_off}）；
    /// - 开关开但没 token → 勾选框勾着，提示说「缺 token」（不是矛盾：开关开着、缺凭据）；
    /// - 开关开且有 token → 两边都说可用。
    ///
    /// 关键：`enabled` 必须取**统一判定**（运行时门闩读的那一份），
    /// 否则会出现「勾选框显示关、运行时其实开着 Discogs」的分叉。
    #[tokio::test]
    async fn discogs_config_route_never_contradicts_itself() {
        async fn cfg_of(st: &AppState) -> serde_json::Value {
            let app = crate::routes::build(st.clone());
            let res = app
                .oneshot(
                    axum::http::Request::get("/api/discogs/config")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), axum::http::StatusCode::OK);
            let body = to_bytes(res.into_body(), 1_000_000).await.unwrap();
            serde_json::from_slice(body.as_ref()).unwrap()
        }

        // 开关关（有 token，用户显式关掉）。
        let off = state_with(|c| {
            discogssource::save(
                c,
                &discogssource::Config {
                    enabled: false,
                    token: "tok-off".to_string(),
                },
            )
            .unwrap();
        });
        // 开关开、有 token。
        let on = state_with(|c| {
            discogssource::save(
                c,
                &discogssource::Config {
                    enabled: true,
                    token: "tok-on".to_string(),
                },
            )
            .unwrap();
        });
        // 开关开、没 token：勾选框勾着，但缺凭据。
        let on_without_token = state_with(|c| {
            discogssource::save(
                c,
                &discogssource::Config {
                    enabled: true,
                    token: String::new(),
                },
            )
            .unwrap();
        });

        let off_v = cfg_of(&off).await;
        let on_v = cfg_of(&on).await;
        let owt_v = cfg_of(&on_without_token).await;

        assert_eq!(off_v["enabled"], false);
        assert_eq!(off_v["state"], "disabled");
        assert_eq!(on_v["enabled"], true);
        assert_eq!(on_v["state"], "enabled");
        assert_eq!(owt_v["enabled"], true, "开关是开的，勾选框必须勾着");
        assert_eq!(owt_v["state"], "unconfigured", "缺凭据要说缺凭据");

        // 勾选框与运行时门闩必须同一份判定。
        for (st, expected) in [(&off, false), (&on, true)] {
            let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(
                config::source_enabled(&conn, "discogs"),
                Some(expected),
                "统一判定与界面勾选框必须一致"
            );
        }
    }

    /// issue #338（修复后）：provider 清单必须**反映** `/api/sources` 里的 MB 开关，
    /// 并与**真实零请求证据**跑在同一份判定上。
    ///
    /// 1) **清单侧**：MB 的开关在 `/api/sources` 里，用户关掉后清单曾仍报
    ///    `enabled=true`、无原因——与统一判定 `source_enabled("musicbrainz") == Some(false)`
    ///    矛盾。修复后清单报 `enabled=false` / `state=disabled` + 原因。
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
    async fn providers_list_reflects_musicbrainz_switch_while_request_gate_holds_zero_requests() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        // MB 关闭（/api/sources 里的开关）
        let off = state_with(|c| {
            let mut list = crate::sources::defaults();
            list[0].enabled = false; // MusicBrainz
            crate::sources::save(c, &list).unwrap();
        });
        let items = providers_items_over_http(&off).await;
        let mb = item(&items, "musicbrainz");

        // 清单必须接入 MB 开关：不再替用户说「可用」。
        assert_eq!(mb["enabled"], false, "清单必须接入 MB 开关");
        assert_eq!(mb["state"], "disabled");
        assert_eq!(
            mb["unavailable_reason"], "MusicBrainz 已在设置中关闭",
            "清单必须说清为什么不可用"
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
        let on = state_with(|_| {});
        // 清单侧同样翻过来：MB 开启时清单必须报可用（不能一律 disabled）。
        let on_items = providers_items_over_http(&on).await;
        let on_mb = item(&on_items, "musicbrainz");
        assert_eq!(on_mb["enabled"], true);
        assert_eq!(on_mb["state"], "enabled");
        assert!(on_mb["unavailable_reason"].is_null());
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

    // ---- 识别模式开关（#15 AC1 / AC3） ----

    /// 走真实路由 PUT /api/config，返回状态码与响应体。
    async fn put_config(st: &AppState, key: &str, value: &str) -> (u16, serde_json::Value) {
        let app = crate::routes::build(st.clone());
        let res = app
            .oneshot(
                axum::http::Request::put("/api/config")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(format!(
                        r#"{{"key":"{key}","value":"{value}"}}"#
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = res.status().as_u16();
        let body = to_bytes(res.into_body(), 1_000_000).await.unwrap();
        let json: serde_json::Value =
            serde_json::from_slice(body.as_ref()).unwrap_or(serde_json::Value::Null);
        (status, json)
    }

    /// 三个合法模式都能存；非法值一律 400，不落库。
    ///
    /// 走真实路由（线级契约）：校验只写在 handler 里的话，
    /// 换成直接调 `config::save` 的测试就测不到。
    #[tokio::test]
    async fn recognize_mode_accepts_three_modes_and_rejects_others() {
        let st = state_with(|_| {});
        for mode in ["legacy", "shadow"] {
            let (status, body) = put_config(&st, "recognize.mode", mode).await;
            assert_eq!(status, 200, "{mode} 必须能存：{body}");
            assert_eq!(body["value"], mode);
        }
        let (status, body) = put_config(&st, "recognize.mode", "v3").await;
        assert_eq!(status, 400, "非法模式必须被拒：{body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap_or_default()
                .contains("未知识别模式"),
            "错误文案要说清是模式不认：{body}"
        );
        // 拒绝之后不能落库：库里应仍是上一个合法值。
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(config::recognize_mode(&conn), "shadow");
    }

    /// 门禁没过时 `v2` 必须被拒（#810：这是**唯一**一道门了）。
    /// 拒绝时要给出**为什么**（用户看得懂），不能只回一个状态码。
    #[tokio::test]
    async fn recognize_mode_v2_is_refused_with_a_reason() {
        let st = state_with(|_| {});
        let (status, body) = put_config(&st, "recognize.mode", "v2").await;
        assert_eq!(status, 400, "门禁未过时 v2 不可启用：{body}");
        let msg = body["message"].as_str().unwrap_or_default();
        assert!(
            msg.contains("评估门禁"),
            "拒绝理由要说清是评估门禁没过：{body}"
        );
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(
            config::recognize_mode(&conn),
            "legacy",
            "被拒的 v2 不能落库"
        );
    }

    /// **门禁达标后 `v2` 可以启用**（#15 AC3 / #810）：引擎侧落地后不再有
    /// 「引擎尚未落地」那道恒真门，否则用户永远开不了新规则。
    ///
    /// #833 裁决 A 之后，门禁的证据是 `<data_dir>/eval/replay-gate.json`
    /// （v2 自己的评估结论），不再是 `precision_stat` 里的现行引擎精度。
    ///
    /// 变异（把 `v2_block_reason` 改回恒 `Some`，或把这道校验写死拒绝）下本用例红。
    #[tokio::test]
    async fn recognize_mode_v2_is_accepted_after_gate_passes() {
        let st = state_with(|_| {});
        // 放一份「够新 + 下界达标」的 v2 评估结论到数据目录（离线流程的产物）。
        let report = st.data_dir.join(recognize_mode::EVAL_REPORT_REL);
        std::fs::create_dir_all(report.parent().unwrap()).unwrap();
        std::fs::write(
            &report,
            r#"{"schema":"replay-gate/1","holdout_stats":{"auto_precision":1.0,"auto_precision_wilson_lower_95":0.96}}"#,
        )
        .unwrap();
        // 先确认门禁这一侧确实是「通过」的，否则本用例证明不了「门禁过了就能开」。
        {
            let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
            let (passed, why) = recognize_mode::eval_gate(&conn, &st.data_dir);
            assert!(passed, "本用例的前提是门禁已过：{why}");
        }
        let (status, body) = put_config(&st, "recognize.mode", "v2").await;
        assert_eq!(status, 200, "门禁过了就该能开 v2：{body}");
        assert_eq!(body["value"], "v2");
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(config::recognize_mode(&conn), "v2", "v2 必须真的落库");
    }
}
