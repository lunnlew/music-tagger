//! 多源注册表（#1031 第 3 片）：进程级全局单例，持有 `SourceRegistry`。
//!
//! 设计选择：用 `OnceLock<Mutex<SourceRegistry>>` 全局单例，而不是塞进 `AppState`——
//! mt-server 已有多个进程级单例（coversource 的 STORE_GATE、musicbrainz 的 LOCK、
//! qqsource 的 state、watch 的 WATCHER），这与现有风格一致，且不波及 14 处 `AppState`
//! 构造点（生产 + 测试）。
//!
//! 默认注册：MusicBrainz（主源，默认启用）+ QQ / 网易云（逆向接口，ToS 风险，
//! 默认关闭——对齐设计文档 §5「不接 QQ/网易云」的风险底线，仅用户显式启用才出网）。
//! 每个源的 `enabled` 状态由调用方在接线时从配置注入（`config::source_enabled`）。

// 待第 3b 片接线到 `/api/match` 与后台刮削前，registry/search_all/provider_statuses
// 尚无调用方——标注为待接线的 seam，避免 -D warnings 把 dead_code 升级为 error。
#![allow(dead_code)]

use mt_sources::SourceError;
use mt_sources::http::UreqClient;
use mt_sources::provider::{SearchQuery, SourceCandidate, SourceRegistry};
use std::sync::{Mutex, OnceLock};

/// 进程级全局注册表。
static REGISTRY: OnceLock<Mutex<SourceRegistry>> = OnceLock::new();

/// 取全局注册表；首次调用时初始化默认源。
pub fn registry() -> &'static Mutex<SourceRegistry> {
    REGISTRY.get_or_init(|| {
        let mut reg = SourceRegistry::new();
        reg.register(Box::new(mt_sources::MusicBrainzSource::with_factory(
            || Box::new(UreqClient::for_source("musicbrainz")),
        )));
        // 逆向接口源默认关闭（ToS 风险底线）；接线时由配置注入开关。
        reg.register(Box::new(
            mt_sources::QQSource::with_factory(|| Box::new(UreqClient::for_source("qq")))
                .with_enabled(false),
        ));
        reg.register(Box::new(
            mt_sources::NetEaseSource::with_factory(|| Box::new(UreqClient::for_source("netease")))
                .with_enabled(false),
        ));
        Mutex::new(reg)
    })
}

/// 某源的默认启用状态（对齐初始注册：MB 开、QQ/网易云关——ToS 风险底线）。
fn default_enabled(id: &str) -> bool {
    id == "musicbrainz"
}

/// 多源派发（对应 `SourceRegistry::search_all`）：先按配置同步各源开关，
/// 再只派发 enabled 且未熔断的源。
///
/// 配置来自 `config::source_enabled(conn, id)`：`Some(v)` 用用户保存的开关，
/// `None`（unconfigured / default_off）回落默认（[`default_enabled`]）。
pub fn search_all(
    conn: &rusqlite::Connection,
    q: &SearchQuery,
    only: &[&str],
) -> Vec<(String, Result<Vec<SourceCandidate>, SourceError>)> {
    let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
    // 按配置同步各源开关（遍历已注册的源 id）。
    let ids: Vec<&str> = guard.descriptors().iter().map(|d| d.id).collect();
    for id in ids {
        let enabled =
            crate::config::source_enabled(conn, id).unwrap_or_else(|| default_enabled(id));
        guard.set_enabled(id, enabled);
    }
    guard.search_all(q, only)
}

/// 逐源状态（给设置页 / 清单接口用）。
pub fn provider_statuses() -> Vec<mt_sources::provider::ProviderStatus> {
    let guard = registry().lock().unwrap_or_else(|e| e.into_inner());
    guard.provider_statuses()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_defaults_to_three_sources() {
        let guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        let ids: Vec<&str> = guard.descriptors().iter().map(|d| d.id).collect();
        assert_eq!(ids, vec!["musicbrainz", "qq", "netease"]);
    }

    #[test]
    fn qq_and_netease_default_disabled() {
        let statuses = provider_statuses();
        let qq = statuses.iter().find(|s| s.descriptor.id == "qq").unwrap();
        let ne = statuses
            .iter()
            .find(|s| s.descriptor.id == "netease")
            .unwrap();
        assert!(!qq.enabled, "QQ 逆向接口默认关闭");
        assert!(!ne.enabled, "网易云逆向接口默认关闭");
        let mb = statuses
            .iter()
            .find(|s| s.descriptor.id == "musicbrainz")
            .unwrap();
        assert!(mb.enabled, "MB 主源默认启用");
    }
}
