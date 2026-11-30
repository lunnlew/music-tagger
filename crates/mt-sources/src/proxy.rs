//! 按数据源区分的代理配置。
//!
//! 需求：不同源可能要走不同的出口——MusicBrainz 直连更稳、QQ/网易云需要代理，
//! Deezer 在部分地区不通。所以代理是**每个源独立**的开关，而不是全局一刀切。
//!
//! 优先级：**界面配置 > 环境变量 > 默认直连**。
//! - 界面配置：存 `preference` 表（`/api/sources` 的 `proxy` 字段），改完立刻生效
//! - `MT_PROXY_<SOURCE>`：该源专用，如 `MT_PROXY_QQ=http://127.0.0.1:7890`
//! - `MT_PROXY`：未单独配置时的默认值
//! - 取值为 `direct` / `off` / `none` / 空 → 明确不走代理（覆盖默认值）
//! - 都不配置 → 不走代理
//!
//! `<SOURCE>` 用大写下划线名：`MUSICBRAINZ` / `ACOUSTID` / `QQ` / `NETEASE`。

/// 一个源最终采用的出网方式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyChoice {
    Direct,
    Url(String),
}

impl ProxyChoice {
    pub fn url(&self) -> Option<&str> {
        match self {
            ProxyChoice::Direct => None,
            ProxyChoice::Url(u) => Some(u),
        }
    }

    pub fn is_direct(&self) -> bool {
        matches!(self, ProxyChoice::Direct)
    }
}

/// 纯解析：`per_source` 优先于 `global`；显式关闭优先于两者。
pub fn resolve(per_source: Option<&str>, global: Option<&str>) -> ProxyChoice {
    let pick = per_source
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| global.map(str::trim).filter(|s| !s.is_empty()));
    match pick {
        None => ProxyChoice::Direct,
        Some(v) => {
            let low = v.to_ascii_lowercase();
            if matches!(low.as_str(), "direct" | "off" | "none" | "no") {
                ProxyChoice::Direct
            } else {
                ProxyChoice::Url(v.to_string())
            }
        }
    }
}

/// 界面里配置的每源代理（存 preference，启动/保存时注入）。
/// 环境变量优先级更高：运维要能临时压过界面设置。
static OVERRIDES: std::sync::OnceLock<
    std::sync::RwLock<std::collections::HashMap<String, String>>,
> = std::sync::OnceLock::new();

/// 测试专用：独占进程级代理 overrides 的锁。
///
/// `set_overrides` 写的是**进程级全局** map（且只能整张替换）；`cargo test` 并行跑时
/// 多个用例会互相踩踏——一个用例刚写好的 override 被另一个用例整张 map 覆盖掉，
/// 表现为「代理断言莫名其妙失败」。所有调用 `set_overrides` 的用例都必须先拿这把锁。
/// 与 mt-server 的 `tests::PROXY_OVERRIDES_LOCK` 是同一模式。
#[cfg(test)]
pub(crate) static OVERRIDES_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 测试专用守卫：独占进程级代理 overrides，并在 Drop 时清空（panic unwind 也成立）。
#[cfg(test)]
pub(crate) struct OverridesGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
}

#[cfg(test)]
impl OverridesGuard {
    pub(crate) fn acquire() -> Self {
        Self {
            _lock: OVERRIDES_LOCK.lock().unwrap_or_else(|e| e.into_inner()),
        }
    }
}

#[cfg(test)]
impl Drop for OverridesGuard {
    fn drop(&mut self) {
        // 先恢复 map，再释放锁（字段在 Drop 之后才析构）。
        set_overrides(std::collections::HashMap::new());
    }
}

fn overrides() -> &'static std::sync::RwLock<std::collections::HashMap<String, String>> {
    OVERRIDES.get_or_init(|| std::sync::RwLock::new(std::collections::HashMap::new()))
}

/// 用数据库里的配置替换当前 overrides（值为 `direct` 表示该源直连）。
pub fn set_overrides(map: std::collections::HashMap<String, String>) {
    if let Ok(mut w) = overrides().write() {
        *w = map;
    }
}

/// 界面配置里该源的取值。
pub fn stored_for(name: &str) -> Option<String> {
    overrides().read().ok().and_then(|m| m.get(name).cloned())
}

/// 该源的实际配置：**界面配置 > 环境变量 > 默认直连**。
///
/// 界面优先是因为它就在用户眼前、改完立刻生效；环境变量作为部署期兜底，
/// 没有界面配置（或换机器部署）时才起作用。
pub fn for_source(name: &str) -> ProxyChoice {
    if let Some(v) = stored_for(name) {
        return resolve(Some(&v), None);
    }
    let key = format!(
        "MT_PROXY_{}",
        name.to_ascii_uppercase().replace(['-', '.'], "_")
    );
    if let Ok(v) = std::env::var(&key)
        && !v.trim().is_empty()
    {
        return resolve(Some(&v), None);
    }
    let global = std::env::var("MT_PROXY").ok();
    resolve(None, global.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn per_source_wins_over_global() {
        assert_eq!(
            resolve(Some("http://a:1"), Some("http://b:2")),
            ProxyChoice::Url("http://a:1".into())
        );
        assert_eq!(
            resolve(None, Some("http://b:2")),
            ProxyChoice::Url("http://b:2".into())
        );
    }

    #[test]
    fn explicit_direct_disables_global() {
        // 关键场景：全局配了代理，但某个源必须直连
        for v in ["direct", "off", "none", "DIRECT", " none "] {
            assert_eq!(
                resolve(Some(v), Some("http://b:2")),
                ProxyChoice::Direct,
                "值 {v} 应视为直连"
            );
        }
    }

    #[test]
    fn empty_values_count_as_unset() {
        assert_eq!(resolve(Some("  "), None), ProxyChoice::Direct);
        assert_eq!(
            resolve(Some(""), Some("http://b:2")),
            ProxyChoice::Url("http://b:2".into())
        );
    }

    #[test]
    fn nothing_configured_means_direct() {
        assert!(resolve(None, None).is_direct());
    }
}
