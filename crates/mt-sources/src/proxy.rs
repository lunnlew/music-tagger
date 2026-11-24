//! 按数据源区分的代理配置。
//!
//! 需求：不同源可能要走不同的出口——MusicBrainz 直连更稳、QQ/网易云需要代理，
//! Deezer 在部分地区不通。所以代理是**每个源独立**的开关，而不是全局一刀切。
//!
//! 规则（env 优先，便于部署时不改库）：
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

/// 该源的实际配置（读环境变量）。
pub fn for_source(name: &str) -> ProxyChoice {
    let key = format!("MT_PROXY_{}", name.to_ascii_uppercase().replace(['-', '.'], "_"));
    let per = std::env::var(&key).ok();
    let global = std::env::var("MT_PROXY").ok();
    resolve(per.as_deref(), global.as_deref())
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
        assert_eq!(resolve(None, Some("http://b:2")), ProxyChoice::Url("http://b:2".into()));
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
        assert_eq!(resolve(Some(""), Some("http://b:2")), ProxyChoice::Url("http://b:2".into()));
    }

    #[test]
    fn nothing_configured_means_direct() {
        assert!(resolve(None, None).is_direct());
    }
}
