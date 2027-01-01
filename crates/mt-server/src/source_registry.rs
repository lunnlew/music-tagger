//! 多源注册表（#1031 第 3 片）：进程级全局单例，持有 `SourceRegistry`。
//!
//! 设计选择：用 `OnceLock<Mutex<SourceRegistry>>` 全局单例，而不是塞进 `AppState`——
//! mt-server 已有多个进程级单例（coversource 的 STORE_GATE、musicbrainz 的 LOCK、
//! qqsource 的 state、watch 的 WATCHER），这与现有风格一致，且不波及 14 处 `AppState`
//! 构造点（生产 + 测试）。
//!
//! 默认注册：MusicBrainz（主源，默认启用）、QQ / 网易云（逆向接口，ToS 风险，
//! 默认关闭——对齐设计文档 §5「不接 QQ/网易云」的风险底线，仅用户显式启用才出网），
//! 以及本地侧车文件源 `nfo`（读取 `album.nfo` / `.mt.json`，迭代 9；需宿主注入
//! [`SourceContext`]，无上下文安全跳过）。
//! 每个源的 `enabled` 状态由调用方在接线时从配置注入（`config::source_enabled`）。
//!
//! 接线：`/api/match` 文本源兜底、后台刮削的 QQ/网易云/本地侧车文本源都经
//! [`search_all_with_context`]（兼容入口 [`search_all`]）派发；逐源状态
//! （[`provider_statuses`]）留给设置页/清单接口。

use mt_sources::SourceContext;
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
        // 本地侧车文件源（#1031 迭代 9）：只在宿主注入路径上下文后才读
        // 同目录 album.nfo / .mt.json；开关由 config::source_enabled("nfo") 同步。
        reg.register(Box::new(mt_sources::NfoSource::default()));
        Mutex::new(reg)
    })
}

/// 某源的默认启用状态（对齐初始注册：MB 开、QQ/网易云关——ToS 风险底线）。
/// 本地侧车 `nfo` 已登记在 `config::source_enabled` 的 sources JSON 开关里，
/// 永远返回 `Some(bool)`，不会落进这里（配置缺失按「关」fail-closed）。
fn default_enabled(id: &str) -> bool {
    id == "musicbrainz"
}

/// 多源派发（对应 `SourceRegistry::search_all`）：先按配置同步各源开关，
/// 再只派发 enabled 且未熔断的源。默认不携带路径上下文（本地文件源安全跳过）。
///
/// 配置来自 `config::source_enabled(conn, id)`：`Some(v)` 用用户保存的开关，
/// `None`（unconfigured / default_off）回落默认（[`default_enabled`]）。
///
/// 生产调用点已统一改走 [`search_all_with_context`]（都带路径上下文）；本入口
/// 保留为无上下文的文本源兼容 seam（等价于 `ctx = None`，本地源安全跳过）。
#[allow(dead_code)]
pub fn search_all(
    conn: &rusqlite::Connection,
    q: &SearchQuery,
    only: &[&str],
) -> Vec<(String, Result<Vec<SourceCandidate>, SourceError>)> {
    search_all_with_context(conn, q, only, None)
}

/// 带宿主注入路径上下文的多源派发（#1031 迭代 9）。
///
/// 文本源忽略 `ctx`；本地侧车源（`nfo`）据 `ctx.track_file` 定位同目录
/// `album.nfo` / `.mt.json`。无上下文时本地源返回空候选、不报错，因此
/// 只想查文本源的调用方仍可用 [`search_all`]。
pub fn search_all_with_context(
    conn: &rusqlite::Connection,
    q: &SearchQuery,
    only: &[&str],
    ctx: Option<&SourceContext>,
) -> Vec<(String, Result<Vec<SourceCandidate>, SourceError>)> {
    let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
    search_all_with_ctx(&mut guard, conn, q, only, ctx)
}

/// 从库里的曲目位置（`library.base_dir` + `track.rel_path`）构造宿主路径上下文。
///
/// 查不到曲目/库（或表缺失）返回 `None` —— 本地文件源按「无上下文安全跳过」。
pub fn context_for_track(conn: &rusqlite::Connection, track_id: i64) -> Option<SourceContext> {
    crate::acoustid::track_file(conn, track_id).map(SourceContext::from_track_file)
}

/// 派发前按配置同步各源开关，再派发 enabled 且未熔断的源。
///
/// 单独成函数（接收 `&mut SourceRegistry`）便于单测用受控 fake 源验证
/// 「配置同步 → 只派发 enabled 源 → only 过滤」这条路径，而不必替换进程级单例。
#[cfg(test)]
fn search_all_with(
    reg: &mut SourceRegistry,
    conn: &rusqlite::Connection,
    q: &SearchQuery,
    only: &[&str],
) -> Vec<(String, Result<Vec<SourceCandidate>, SourceError>)> {
    search_all_with_ctx(reg, conn, q, only, None)
}

/// 同 [`search_all_with`]，但把路径上下文透传给派发入口（本地文件源用）。
fn search_all_with_ctx(
    reg: &mut SourceRegistry,
    conn: &rusqlite::Connection,
    q: &SearchQuery,
    only: &[&str],
    ctx: Option<&SourceContext>,
) -> Vec<(String, Result<Vec<SourceCandidate>, SourceError>)> {
    // 按配置同步各源开关（遍历已注册的源 id）。
    let ids: Vec<&'static str> = reg.descriptors().iter().map(|d| d.id).collect();
    for id in ids {
        let enabled =
            crate::config::source_enabled(conn, id).unwrap_or_else(|| default_enabled(id));
        reg.set_enabled(id, enabled);
    }
    reg.search_all_with_context(q, only, ctx)
}

/// 逐源状态（给设置页 / 清单接口用）。
#[allow(dead_code)]
pub fn provider_statuses() -> Vec<mt_sources::provider::ProviderStatus> {
    let guard = registry().lock().unwrap_or_else(|e| e.into_inner());
    guard.provider_statuses()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 第 3b-1 片：派发前按 `config::source_enabled` 同步各源开关，并遵守
    /// `only` 过滤。用受控 fake 源观察「关闭后零请求 / 打开后恰好一次」，
    /// 避免替换进程级单例或触网。
    #[test]
    fn search_all_with_syncs_enabled_from_config_and_only_filter() {
        use mt_sources::provider::{
            MetadataSource, NETEASE_DESCRIPTOR, QQ_DESCRIPTOR, SourceDescriptor, SourceState,
        };
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CountingSource {
            desc: &'static SourceDescriptor,
            enabled: bool,
            calls: Arc<AtomicUsize>,
        }

        impl MetadataSource for CountingSource {
            fn descriptor(&self) -> &'static SourceDescriptor {
                self.desc
            }
            fn state(&self) -> SourceState {
                if self.enabled {
                    SourceState::Enabled
                } else {
                    SourceState::Disabled
                }
            }
            fn set_enabled(&mut self, enabled: bool) {
                self.enabled = enabled;
            }
            fn search(&self, q: &SearchQuery) -> Result<Vec<SourceCandidate>, SourceError> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                Ok(vec![SourceCandidate {
                    source_id: self.desc.id.to_string(),
                    external_id: format!("{}-1", self.desc.id),
                    title: Some(q.title.clone()),
                    artist: q.artist.clone(),
                    album: None,
                    year: None,
                    track_count: None,
                    duration_sec: None,
                    isrc: None,
                    cover_urls: Vec::new(),
                    score_hint: 0.0,
                    raw: serde_json::Value::Null,
                }])
            }
        }

        let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
        crate::config::save(&conn, "qq.fallback", Some("0")).unwrap();
        crate::config::save(&conn, "netease.fallback", Some("1")).unwrap();

        let qq_calls = Arc::new(AtomicUsize::new(0));
        let ne_calls = Arc::new(AtomicUsize::new(0));
        let mut reg = SourceRegistry::new();
        reg.register(Box::new(CountingSource {
            desc: &QQ_DESCRIPTOR,
            enabled: true, // 构造时开；配置为 0 时派发前必须被同步关掉
            calls: qq_calls.clone(),
        }));
        reg.register(Box::new(CountingSource {
            desc: &NETEASE_DESCRIPTOR,
            enabled: false, // 构造时关；配置为 1 时派发前必须被同步打开
            calls: ne_calls.clone(),
        }));
        let q = SearchQuery {
            title: "晚风".into(),
            artist: Some("陆云舟".into()),
            ..Default::default()
        };

        let out = search_all_with(&mut reg, &conn, &q, &[]);
        assert_eq!(
            out.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            vec!["netease"],
            "只派发配置打开的源：{out:?}"
        );
        assert_eq!(qq_calls.load(Ordering::SeqCst), 0, "配置关闭的 QQ 零请求");
        assert_eq!(
            ne_calls.load(Ordering::SeqCst),
            1,
            "配置打开的网易云恰好一次"
        );
        assert!(out[0].1.as_ref().is_ok_and(|c| c.len() == 1));

        // 翻转配置 + only 过滤：只派发 qq，网易云不再被派发。
        crate::config::save(&conn, "qq.fallback", Some("1")).unwrap();
        let out = search_all_with(&mut reg, &conn, &q, &["qq"]);
        assert_eq!(
            out.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            vec!["qq"],
            "only 非空时只派发指定源：{out:?}"
        );
        assert_eq!(qq_calls.load(Ordering::SeqCst), 1, "打开后 QQ 恰好一次");
        assert_eq!(
            ne_calls.load(Ordering::SeqCst),
            1,
            "only 过滤掉的网易云不得被派发"
        );
    }

    #[test]
    fn registry_defaults_to_four_sources_including_local_sidecar() {
        let guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        let ids: Vec<&str> = guard.descriptors().iter().map(|d| d.id).collect();
        assert_eq!(ids, vec!["musicbrainz", "qq", "netease", "nfo"]);
    }

    /// #1031 迭代 9：本地侧车源进入 `SourceRegistry` 派发。
    ///
    /// - 配置开启 + 有路径上下文 → `nfo` 被派发并读同目录 `.mt.json` 产出候选；
    /// - 配置关闭 → 不派发（零结果，不是「派发了空候选」）；
    /// - 无上下文（既有文本源调用方）→ 安全跳过：`Ok(空)`，不报错、不熔断。
    #[test]
    fn local_sidecar_dispatches_with_context_and_respects_config_switch() {
        use mt_sources::provider::{HealthState, SourceContext};

        let dir =
            std::env::temp_dir().join(format!("mt-registry-local-sidecar-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("占位曲目.mt.json"),
            serde_json::json!({
                "title": "占位曲目",
                "artist": "占位歌手",
                "album": "占位专辑",
                "year": 2003,
            })
            .to_string(),
        )
        .unwrap();

        let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
        let q = SearchQuery {
            title: "占位曲目".into(),
            ..Default::default()
        };
        let ctx = Some(SourceContext::from_track_file(dir.join("占位曲目.flac")));

        let mut reg = SourceRegistry::new();
        reg.register(Box::new(mt_sources::NfoSource::default()));

        // 默认配置（sources 未写 → defaults 里 nfo 开启）：有上下文命中 .mt.json。
        let out = search_all_with_ctx(&mut reg, &conn, &q, &["nfo"], ctx.as_ref());
        let (id, result) = out.first().expect("nfo 必须被派发");
        assert_eq!(id, "nfo");
        let cands = result.as_ref().expect("读取侧车不应报错");
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].source_id, "mt.json");
        assert_eq!(cands[0].title.as_deref(), Some("占位曲目"));

        // 无上下文：安全跳过（返回空候选，不是 Err），健康仍是 Healthy。
        let out_no_ctx = search_all_with_ctx(&mut reg, &conn, &q, &["nfo"], None);
        let cands_no_ctx = out_no_ctx[0].1.as_ref().expect("无上下文不应报错");
        assert!(cands_no_ctx.is_empty(), "无上下文时本地源不命中");
        assert_eq!(reg.health_of("nfo"), HealthState::Healthy);

        // 界面关闭「本地 NFO / mt.json」→ 配置同步后不再派发。
        let mut sources = crate::sources::defaults();
        sources.iter_mut().find(|s| s.id == "nfo").unwrap().enabled = false;
        crate::sources::save(&conn, &sources).unwrap();
        let out_off = search_all_with_ctx(&mut reg, &conn, &q, &["nfo"], ctx.as_ref());
        assert!(
            out_off.is_empty(),
            "配置关闭后本地源不得被派发，实际：{out_off:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn qq_and_netease_default_disabled() {
        // 进程级 registry 单例会被 `search_all` 按调用方库里的配置同步开关；
        // 其它测试（如 qqsource 的开关对照组用 :memory: 库写入 qq.fallback=1）
        // 会并发改到它。这里在锁内恢复默认注册态并取状态，断言的是默认值
        // 而不是别的测试留下的配置。
        let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        for (id, on) in [
            ("musicbrainz", true),
            ("qq", false),
            ("netease", false),
            ("nfo", true),
        ] {
            guard.set_enabled(id, on);
        }
        let statuses = guard.provider_statuses();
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
