//! 版本号比较（自动更新用）。

/// `latest` 是否真的比 `current` 新。
///
/// 只比数字段（`major.minor.patch`），忽略 `-beta` 这类后缀；
/// 同版本号不算「有更新」；任一侧解析不出来则**不提示更新**（宁可漏报不误报）。
pub fn version_is_newer(latest: &str, current: &str) -> bool {
    /// 解析失败返回 None。
    fn parts(v: &str) -> Option<(u64, u64, u64)> {
        let core = v.split(['-', '+']).next()?.trim();
        let mut it = core.split('.');
        // 第一段必须能解析成数字，否则视为「无法比较」
        let major = it.next()?.trim().parse::<u64>().ok()?;
        let minor = it.next().and_then(|p| p.trim().parse().ok()).unwrap_or(0);
        let patch = it.next().and_then(|p| p.trim().parse().ok()).unwrap_or(0);
        Some((major, minor, patch))
    }
    match (parts(latest), parts(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::version_is_newer;

    #[test]
    fn detects_newer_versions() {
        assert!(version_is_newer("0.3.0", "0.2.0"));
        assert!(version_is_newer("1.0.0", "0.9.9"));
        assert!(version_is_newer("0.2.10", "0.2.9"));
        assert!(version_is_newer("0.2", "0.1.9"));
    }

    #[test]
    fn same_or_older_is_not_newer() {
        assert!(!version_is_newer("0.2.0", "0.2.0"));
        assert!(!version_is_newer("0.1.9", "0.2.0"));
        // 后缀被忽略：0.2.0 与 0.2.0-beta.1 视为同版本
        assert!(!version_is_newer("0.2.0", "0.2.0-beta.1"));
        assert!(version_is_newer("0.2.1-beta.1", "0.2.0"));
    }

    #[test]
    fn malformed_input_fails_closed() {
        assert!(!version_is_newer("", "0.2.0"));
        assert!(!version_is_newer("0.2.0", ""));
        assert!(!version_is_newer("abc", "0.2.0"));
        // 当前版本解析不出来时无法判断新旧 -> 不提示更新
        assert!(!version_is_newer("1.0.0", "abc"));
    }
}
