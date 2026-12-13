//! 按领域拆分的 HTTP 路由 handlers + 路由表组装。
//!
//! T97/T98：所有 handler 与路由表都从 lib.rs 逐字搬迁，行为等价。

use axum::Router;
use axum::routing::{get, post};

use crate::AppState;
use crate::*;

pub(crate) mod batch;
pub(crate) mod config;
pub(crate) mod cover;
pub(crate) mod covers;
pub(crate) mod fingerprint;
pub(crate) mod gaps;
pub(crate) mod history;
pub(crate) mod infra;
pub(crate) mod jobs;
pub(crate) mod library;
pub(crate) mod locks;
pub(crate) mod lyrics;
pub(crate) mod misc;
pub(crate) mod nametag;
pub(crate) mod ops;
pub(crate) mod organize;
pub(crate) mod review;
pub(crate) mod scan;
pub(crate) mod scrape;
pub(crate) mod shadow;
pub(crate) mod sidecar;
pub(crate) mod static_assets;
pub(crate) mod tracks;
pub(crate) mod watch;
pub(crate) mod writefile;

pub(crate) fn build(state: AppState) -> Router {
    Router::new()
        .route("/api/login", post(login))
        .route("/api/tracks", get(list_tracks))
        .route("/api/tracks/{id}", get(api_get_track))
        .route("/api/tracks/{id}/versions", get(api_track_versions))
        // 全库写入时间线（#875）：历史页没有 ?track= 时的默认视图。
        .route("/api/versions", get(history::api_versions_timeline))
        .route("/api/tracks/{id}/ops", get(api_track_ops))
        .route(
            "/api/tracks/{id}/lyrics/search",
            get(lyrics::api_lyrics_search),
        )
        .route(
            "/api/tracks/{id}/lyrics/apply",
            post(lyrics::api_lyrics_apply),
        )
        .route("/api/sidecar/export", post(sidecar::api_sidecar_export))
        .route("/api/batch/actions", get(api_batch_actions))
        .route("/api/batch/preview", post(api_batch_preview))
        .route("/api/batch/run", post(api_batch_run))
        .route("/api/libraries/{id}/gaps", get(api_library_gaps))
        // 影子汇总（#795 裁决 C）：复核页顶部那行「会改 X 条」的只读数据源。
        .route(
            "/api/libraries/{id}/shadow-report",
            get(shadow::api_library_shadow_report),
        )
        .route(
            "/api/libraries/{id}/gaps/{kind}",
            get(api_library_gap_items),
        )
        .route(
            "/api/tracks/{id}/mark-missing",
            post(api_track_mark_missing),
        )
        .route("/api/name-to-tag/preview", post(api_nametag_preview))
        .route("/api/name-to-tag/apply", post(api_nametag_apply))
        .route("/api/watch/status", get(api_watch_status))
        .route("/api/watch/config", axum::routing::put(api_watch_config))
        .route("/api/watch/events", get(api_watch_events))
        .route(
            "/api/watch/events/ack-all",
            axum::routing::post(api_watch_ack_all),
        )
        .route("/api/watch/events/{id}/ack", post(api_watch_ack))
        .route(
            "/api/tracks/{id}/field-sources",
            get(api_track_field_sources),
        )
        .route(
            "/api/tracks/{id}/revert/{version_id}",
            post(api_revert_track),
        )
        .route("/api/scan", post(api_scan))
        .route("/api/tracks/{id}/delete", post(api_delete_track))
        .route(
            "/api/tracks/{id}/cover",
            get(api_get_cover)
                .post(api_put_cover)
                .delete(api_delete_cover),
        )
        .route("/api/covers/fill", post(api_covers_fill))
        .route(
            "/api/tracks/{id}/cover/candidates",
            get(api_cover_candidates),
        )
        .route("/api/tracks/{id}/cover/from-url", post(api_cover_from_url))
        .route("/api/tracks/{id}/cover/embed", post(api_embed_cover))
        .route("/api/tracks/{id}/cover/embedded", get(api_embedded_cover))
        .route(
            "/api/acoustid/config",
            get(api_acoustid_config_get).put(api_acoustid_config_put),
        )
        .route("/api/acoustid/lookup", post(api_acoustid_lookup))
        .route("/api/scrape/propose", post(api_scrape_propose))
        .route("/api/scrape/batch", post(api_scrape_batch))
        .route("/api/scrape/state", get(api_scrape_state))
        .route("/api/scrape/proposals", get(api_scrape_proposals))
        .route("/api/scrape/resolved", get(api_scrape_resolved))
        .route("/api/scrape/dismiss", post(api_scrape_dismiss))
        // #493 验收 2 后半：「已处理」里被忽略的建议可以放回复核队列
        .route("/api/scrape/restore", post(api_scrape_restore))
        .route("/api/scrape/apply-all", post(api_scrape_apply_all))
        .route("/api/scrape/recheck", post(api_scrape_recheck))
        .route("/api/scrape/enqueue", post(api_scrape_enqueue))
        .route("/api/logs", get(api_logs))
        .route("/api/config", get(api_config_get).put(api_config_put))
        .route("/api/proxy", get(api_proxy_get).put(api_proxy_put))
        .route("/api/fingerprint/state", get(api_fp_state))
        .route("/api/tags/backfill/state", get(api_tag_backfill_state))
        .route("/api/fingerprint/scan", post(api_fp_rescan))
        .route("/api/tracks/{id}/cover/history", get(api_cover_history))
        .route("/api/tracks/{id}/cover/restore", post(api_restore_cover))
        .route("/api/me", get(api_me))
        .route("/api/sources", get(api_sources_get).put(api_sources_put))
        .route("/api/sources/providers", get(api_source_providers))
        .route(
            "/api/discogs/config",
            get(api_discogs_config_get).put(api_discogs_config_put),
        )
        .route("/api/discogs/test", post(api_discogs_test))
        .route("/api/match", post(api_match))
        .route("/api/encoding/scan", post(api_encoding_scan))
        .route("/api/locks", get(api_locks_list).post(api_lock_acquire))
        .route("/api/locks/{id}/release", post(api_lock_release))
        .route("/api/jobs", get(api_jobs_list).post(create_job))
        .route("/api/jobs/{id}", get(get_job))
        .route("/api/jobs/{id}/pause", post(job_pause))
        .route("/api/jobs/{id}/resume", post(job_resume))
        .route("/api/jobs/{id}/cancel", post(job_cancel))
        .route("/api/events", get(events))
        .route(
            "/api/duplicates",
            get(api_duplicates).post(api_duplicates_ignore),
        )
        // #571 第 6 条：「标记为不重复」必须可撤销，否则界面上「已忽略」只增不减
        .route("/api/duplicates/restore", post(api_duplicates_restore))
        .route("/api/automation/state", get(automation_state))
        .route(
            "/api/automation/manual-check",
            post(api_automation_manual_check),
        )
        // #941：恢复的对偶——「立即熔断」。之前只有库函数，界面没有入口。
        .route(
            "/api/automation/force-suspend",
            post(api_automation_force_suspend),
        )
        .route("/api/audit/pending", get(api_audit_pending))
        .route("/api/audit/verdict", post(api_audit_verdict))
        .route(
            "/api/automation/config",
            get(api_automation_cfg_get).put(api_automation_cfg_put),
        )
        .route("/api/export", post(api_export))
        .route("/api/import/plan", post(api_import_plan))
        .route("/api/import/apply", post(api_import_apply))
        .route("/api/import/mtlib", post(api_import_mtlib))
        .route(
            "/api/backup",
            get(api_backup_list)
                .post(api_backup_create)
                .delete(api_backup_cleanup),
        )
        .route("/api/notifications", get(api_list_notifications))
        .route("/api/notifications/{id}/read", post(api_read_notification))
        .route("/api/trash", get(api_list_trash))
        .route("/api/trash/{id}/restore", post(api_restore_trash))
        .route("/api/trash/purge", post(api_purge_trash))
        .route("/api/libraries/{id}/stats", get(api_library_stats))
        .route("/api/artists", get(api_artists))
        .route("/api/albums", get(api_albums))
        .route("/api/folders", get(api_folders))
        .route("/api/libraries/{id}/counts", get(api_library_counts))
        // 复检历史误标的「不可读」行（#1007）：清标记 + 重新入队
        .route(
            "/api/libraries/{id}/recheck-unreadable",
            post(library::api_recheck_unreadable),
        )
        .route("/api/scrape/retry-failed", post(api_scrape_retry_failed))
        // ADR-0001：交互式接受后的收尾改记 **accepted**（已接受，写库未写盘）
        .route("/api/scrape/mark-accepted", post(api_scrape_mark_accepted))
        // 写入文件（GLOSSARY）：预演 → 执行，把库值刷进音频文件
        .route("/api/write-file/preview", post(api_write_file_preview))
        .route("/api/write-file/apply", post(api_write_file_apply))
        .route("/api/pipeline", get(api_pipeline_state))
        .route(
            "/api/pipeline/scope",
            get(api_scope_get).post(api_scope_set),
        )
        .route("/api/libraries/{id}/roots", post(api_add_root))
        .route("/api/libraries/{id}/roots/update", post(api_update_root))
        .route("/api/libraries/{id}/roots/remove", post(api_remove_root))
        .route(
            "/api/libraries",
            get(api_list_libraries).post(api_create_library),
        )
        .route(
            "/api/libraries/{id}",
            axum::routing::delete(api_delete_library),
        )
        .route(
            "/api/libraries/{id}/level",
            axum::routing::put(api_set_library_level),
        )
        .route(
            "/api/libraries/{id}/excludes",
            axum::routing::put(api_set_library_excludes),
        )
        .route("/api/patches", post(api_patches))
        .route("/api/organize/plan", post(api_organize_plan))
        .route("/api/organize/apply", post(api_organize_apply))
        .route("/api/organize/reverse", post(api_organize_reverse))
        .layer(middleware::from_fn_with_state(state.clone(), require_auth))
        // 存活探针放在鉴权层之后注册：axum 的 layer 只作用于它之前的路由，
        // 因此 /healthz 不经过 require_auth，DB 再忙也能立刻响应
        .route("/healthz", get(healthz))
        .route("/api/metrics", get(api_metrics))
        // 请求级耗时日志：只用来定位「浏览器请求挂起」这类问题，
        // 看请求到底有没有进到 handler、卡在哪一步。
        .layer(axum::middleware::from_fn(
            |req: axum::extract::Request, next: axum::middleware::Next| async move {
                let method = req.method().clone();
                let path = req.uri().path().to_string();
                let t0 = std::time::Instant::now();
                let res = next.run(req).await;
                tracing::info!(
                    %method,
                    path,
                    status = res.status().as_u16(),
                    ms = t0.elapsed().as_millis() as u64,
                    "http request"
                );
                res
            },
        ))
        .layer(cors_layer())
        .with_state(state)
}

/// 放行桌面端的跨源 API 请求。
///
/// 路线 A 之后，桌面前端由 **Tauri 协议**提供（tauri://localhost），
/// 而 API 在 http://127.0.0.1:18081 —— 两者不同源，必须放行，
/// 否则页面能打开但所有接口都是跨源失败。
///
/// 只放行本机与 Tauri 协议来源；其它来源一律不放行。
/// 不开 allow_credentials：桌面端走 Bearer/无鉴权，浏览器端是同源。
fn cors_layer() -> tower_http::cors::CorsLayer {
    use axum::http::header;
    use axum::http::{HeaderValue, Method};
    use tower_http::cors::CorsLayer;

    CorsLayer::new()
        .allow_origin(tower_http::cors::AllowOrigin::predicate(
            move |origin: &HeaderValue, _parts: &axum::http::request::Parts| {
                let s = origin.to_str().unwrap_or("");
                let ok = matches!(
                    s,
                    "tauri://localhost" | "http://tauri.localhost" | "https://tauri.localhost"
                ) || s
                    .strip_prefix("http://")
                    .map(|rest| rest.starts_with("127.0.0.1") || rest.starts_with("localhost"))
                    .unwrap_or(false);
                // tower-http 0.6 的谓词返回 bool：true 就回显这个 origin
                ok
            },
        ))
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE, header::ACCEPT])
        .max_age(std::time::Duration::from_secs(600))
}
